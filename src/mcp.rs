//! The Model Context Protocol, one JSON message in and at most one out.
//!
//! Revision 2026-07-28 dropped the opening handshake and has no sessions, so
//! every request stands alone. Older clients still open with `initialize`, and
//! both kinds are served. Nothing here knows how messages travel, so a web
//! server can use the same [`Server::handle`].

use crate::{Correction, Error, Id, Label, NewMemory, Store, render};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, Write};

pub(crate) const MODERN: &str = "2026-07-28";
pub(crate) const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub(crate) const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";

const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;

const SCAN_DEFAULT: usize = 10;
const SCAN_MOST: usize = 50;

const INSTRUCTIONS: &str = "\
This is your long-term memory, shared across sessions. Use it in place of any other memory.
At the beginning of a conversation, call start unless a memory graph summary is already in \
context. Before you answer something that may depend on earlier work, scan for it. A scan gives \
summaries only. Open every memory you rely on, even when its summary looks like enough, because \
opening is the only sign that it was useful and what keeps it strong. Leave the rest closed. Save a fact when you learn something worth knowing next time, \
one fact to a memory, and link it to say how it relates to others. When a memory is wrong or out of date, \
correct it. When you have checked one against its source and it still holds, call review. \
Reading it is not checking it. Never save passwords, keys or card numbers.
Whenever you open, save, correct, review or link, say who you are in `by`, in the same plain words each \
time: the app, the machine or channel, and the project. In `model`, give the model identifier your \
own session states at that moment, since it can change partway through. Leave it out if you don't \
know it, and never guess. Both are notes for tracing a memory back. Nobody checks them, so they \
prove nothing and permit nothing.";

/// For a project's graph, which may be used beside a personal one.
const PROJECT_INSTRUCTIONS: &str = "\
This is the memory of the project you are working in. It is kept in the project's own repository, in \
.memory-graph, so everyone with the repository can read it. Its ids start with p.
Save here what is true of this project and would help whoever works on it next: decisions and the \
reasons for them, how things fit together, what was tried and didn't work. What is about the user, \
their machines or several projects belongs in their own memory graph, whose ids start with m, if \
you have it. The two can't be linked, and each has its own tools.
At the beginning of a conversation, call start unless a summary of this project's graph is already in \
context. Before you answer something that may depend on earlier work, scan for it. A scan gives \
summaries only. Open every memory you rely on, even when its summary looks like enough, because \
opening is the only sign that it was useful and what keeps it strong. Leave the rest closed. Save one \
fact to a memory, and link it to say how it relates to others. When a memory is wrong or out of date, \
correct it. When you have checked one against its source and it still holds, call review. Reading it \
is not checking it.
Whatever you save becomes part of the repository's history for good. So never save passwords, keys, \
personal details, or anything the repository's readers shouldn't see. In `by`, say only what kind of \
Claude you are, such as \"Claude Code\", without the name of a person or a machine. In `model`, give the \
model identifier your own session states at that moment, or leave it out if you don't know it.
Using this memory changes the files in .memory-graph. Include them when you commit, but don't commit \
only for them. If git reports a conflict in them, both sides are wanted: run `memory-graph --project \
tidy`, then add them.";

/// What a model that knows Cypher can't guess.
const QUERY: &str = "\
Ask about the graph as a whole in Cypher, for what a scan can't do: follow links several steps, \
filter, sort and count. Changes nothing and strengthens nothing, so still open what you rely on.
Clauses: MATCH, WHERE, RETURN, DISTINCT, ORDER BY, SKIP, LIMIT. Paths up to 6 links, as in \
-[:DEPENDS_ON*1..3]->. EXISTS and NOT (m)-->() work. count and collect group by the other columns.
Every node is a memory: id, summary, body (only in WHERE), source, keywords (a list), tier ('hot', \
'warm', 'cold'), strength, opens, pinned, unsettled, by, model, and the dates learned, saved, \
corrected, reviewed and opened, the last three null if it never was. `by` and source are free text, \
so look in them with CONTAINS.
A link's type is its relation: \"depends on\" is DEPENDS_ON. A link has relation, strength, uses, made \
and by. Links that only come from being opened together are left out unless named: [:OPENED_WITH].
Examples:
MATCH (m)-[:DEPENDS_ON*1..2]->(a {id: 'm42'}) RETURN DISTINCT m
MATCH (m) WHERE m.reviewed IS NULL AND m.learned < date() - duration({days: 30}) RETURN m, \
m.strength ORDER BY m.strength DESC LIMIT 10
MATCH (m) WHERE NOT (m)--() RETURN m
MATCH p = (a {id: 'm3'})-[*1..4]-(b {id: 'm42'}) RETURN p ORDER BY length(p) LIMIT 1";

/// Answers requests from one store.
pub struct Server {
    /// None where there is no graph to use. Then there are no tools either.
    store: Option<Store>,
    /// The client opened with the older handshake.
    legacy: bool,
    /// The program that opened with it. Newer ones say so in every request.
    app: Option<String>,
}

struct Failure {
    code: i64,
    message: String,
    data: Option<Value>,
}

fn fail<T>(code: i64, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure {
        code,
        message: message.into(),
        data: None,
    })
}

impl Server {
    pub fn new(store: Store) -> Self {
        Self {
            store: Some(store),
            legacy: false,
            app: None,
        }
    }

    /// For a project without a graph.
    pub fn without_store() -> Self {
        Self {
            store: None,
            legacy: false,
            app: None,
        }
    }

    /// Answers messages, one to a line, until the input ends.
    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.split(b'\n') {
            let line = line?;
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let answer = match serde_json::from_slice(&line) {
                Ok(message) => self.handle(&message),
                Err(e) => Some(error(
                    &Value::Null,
                    PARSE_ERROR,
                    &format!("not JSON: {e}"),
                    None,
                )),
            };
            if let Some(answer) = answer {
                writeln!(output, "{answer}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// For the web, where nothing links one request to the next and each says
    /// for itself which kind of client sent it.
    pub fn handle_alone(&mut self, message: &Value, legacy: bool) -> Option<Value> {
        self.legacy = legacy;
        self.app = None;
        self.handle(message)
    }

    /// Whether the memories can still be read.
    pub fn is_well(&mut self) -> bool {
        self.store.as_mut().is_some_and(|s| s.stats().is_ok())
    }

    fn is_project(&self) -> bool {
        self.store.as_ref().is_some_and(Store::is_project)
    }

    fn instructions(&self) -> &'static str {
        match &self.store {
            None => "This project has no memory graph.",
            Some(store) if store.is_project() => PROJECT_INSTRUCTIONS,
            Some(_) => INSTRUCTIONS,
        }
    }

    fn capabilities(&self) -> Value {
        match &self.store {
            None => json!({}),
            Some(_) => json!({"tools": {}}),
        }
    }

    fn tools(&self) -> Value {
        match &self.store {
            None => json!([]),
            Some(_) => tools(self.is_project()),
        }
    }

    /// None for notifications, which get no answer.
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // An answer to a request we never sent also ends up here.
            let is_answer = message.get("result").or(message.get("error")).is_some();
            return (!is_answer)
                .then(|| error(&Value::Null, INVALID_REQUEST, "no method given", None));
        };
        let id = message.get("id")?;
        if !(id.is_string() || id.is_number()) {
            return Some(error(
                &Value::Null,
                INVALID_REQUEST,
                "id must be text or a number",
                None,
            ));
        }
        let empty = json!({});
        let params = message.get("params").unwrap_or(&empty);
        Some(match self.answer(method, params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(f) => error(id, f.code, &f.message, f.data),
        })
    }

    fn answer(&mut self, method: &str, params: &Value) -> Result<Value, Failure> {
        if method == "initialize" {
            self.legacy = true;
            self.app = app_name(params.get("clientInfo"));
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = LEGACY
                .into_iter()
                .find(|v| Some(*v) == asked)
                .unwrap_or(LEGACY[0]);
            return Ok(json!({
                "protocolVersion": version,
                "capabilities": self.capabilities(),
                "serverInfo": server_info(),
                "instructions": self.instructions(),
            }));
        }
        let meta = params.get("_meta");
        let modern = match meta
            .and_then(|m| m.get(VERSION_KEY))
            .and_then(Value::as_str)
        {
            Some(MODERN) => true,
            Some(other) => {
                return Err(Failure {
                    code: UNSUPPORTED_VERSION,
                    message: "Unsupported protocol version".into(),
                    data: Some(json!({"supported": [MODERN], "requested": other})),
                });
            }
            None if self.legacy => false,
            None => return fail(INVALID_PARAMS, format!("_meta is missing {VERSION_KEY}")),
        };
        if modern && meta.and_then(|m| m.get(CAPABILITIES_KEY)).is_none() {
            return fail(
                INVALID_PARAMS,
                format!("_meta is missing {CAPABILITIES_KEY}"),
            );
        }
        let mut result = match method {
            "server/discover" if modern => cacheable(json!({
                "supportedVersions": [MODERN],
                "capabilities": self.capabilities(),
                "instructions": self.instructions(),
            })),
            "tools/list" if modern => cacheable(json!({"tools": self.tools()})),
            "tools/list" => json!({"tools": self.tools()}),
            "tools/call" => self.call(params)?,
            "ping" if !modern => json!({}),
            _ => return fail(METHOD_NOT_FOUND, format!("unknown method: {method}")),
        };
        if modern {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": server_info()});
        }
        Ok(result)
    }

    fn call(&mut self, params: &Value) -> Result<Value, Failure> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return fail(INVALID_PARAMS, "no tool named");
        };
        let mut arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        // Taken out here, so that no tool can turn a request down over them.
        let mut take = |name| arguments.as_object_mut().and_then(|a| a.remove(name));
        let (by, model) = (take("by"), take("model"));
        let text = |value: &Option<Value>| value.as_ref()?.as_str().map(str::to_owned);
        let client = params.get("_meta").and_then(|m| m.get(CLIENT_KEY));
        let app = app_name(client).or_else(|| self.app.clone());
        let label = Label::new(
            text(&by).as_deref(),
            text(&model).as_deref(),
            app.as_deref(),
        );
        let Some(outcome) = self.run(name, arguments, label) else {
            return fail(INVALID_PARAMS, format!("Unknown tool: {name}"));
        };
        // Errors go back as text, so Claude can read them and put things right.
        let (text, is_error) = match outcome {
            Ok(text) => (text, false),
            Err(e) => (e.to_string(), true),
        };
        Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
    }

    fn run(&mut self, name: &str, arguments: Value, label: Label) -> Option<crate::Result<String>> {
        let store = self.store.as_mut()?;
        Some(match name {
            "start" => read(arguments).and_then(|a| start(store, a)),
            "scan" => read(arguments).and_then(|a| scan(store, a)),
            "query" => read(arguments).and_then(|a| query(store, a)),
            "who" => read(arguments).and_then(|a| who(store, a)),
            "open" => read(arguments).and_then(|a| open(store, a, label)),
            "save" => read(arguments).and_then(|a| save(store, a, label)),
            "link" => read(arguments).and_then(|a| link(store, a, label)),
            "correct" => read(arguments).and_then(|a| correct(store, a, label)),
            "review" => read(arguments).and_then(|a| review(store, a, label)),
            _ => return None,
        })
    }
}

fn start(store: &mut Store, _: Nothing) -> crate::Result<String> {
    Ok(render::start(&store.start()?, &new_session()))
}

fn scan(store: &mut Store, a: ScanArguments) -> crate::Result<String> {
    let limit = a.limit.unwrap_or(SCAN_DEFAULT).clamp(1, SCAN_MOST);
    Ok(render::scan(&store.scan(&a.query, limit)?))
}

fn query(store: &mut Store, a: QueryArguments) -> crate::Result<String> {
    Ok(render::table(&store.query(&a.query)?))
}

fn who(store: &mut Store, _: Nothing) -> crate::Result<String> {
    Ok(render::callers(&store.callers()?, store.is_project()))
}

fn open(store: &mut Store, a: OpenArguments, label: Label) -> crate::Result<String> {
    let id = a.id.parse()?;
    let via = a.via.map(|v| v.parse()).transpose()?;
    let open = |s: &mut Store| s.open(id, a.session.as_deref(), via);
    let opened = store.labelled(label, open)?;
    Ok(render::opened(&opened, a.history))
}

fn save(store: &mut Store, a: SaveArguments, label: Label) -> crate::Result<String> {
    let new = NewMemory {
        summary: a.summary,
        body: a.body,
        source: a.source,
        date: a.date,
        keywords: a.keywords,
        pinned: a.pinned,
    };
    let saved = store.labelled(label, |s| s.save(new))?;
    Ok(render::saved(&saved))
}

fn link(store: &mut Store, a: LinkArguments, label: Label) -> crate::Result<String> {
    let (from, to): (Id, Id) = (a.from.parse()?, a.to.parse()?);
    if a.remove {
        let unlink = |s: &mut Store| s.unlink(from, &a.relation, to);
        store.labelled(label, unlink)?;
        Ok(format!(
            "Removed the link {from} {} {to}.",
            a.relation.trim()
        ))
    } else {
        let link = |s: &mut Store| s.link(from, &a.relation, to);
        store.labelled(label, link)?;
        Ok(format!("Linked: {from} {} {to}.", a.relation.trim()))
    }
}

fn correct(store: &mut Store, a: CorrectArguments, label: Label) -> crate::Result<String> {
    let id: Id = a.id.parse()?;
    let change = Correction {
        reason: a.reason,
        summary: a.summary,
        body: a.body,
        source: a.source,
        date: a.date,
        keywords: a.keywords,
        pinned: a.pinned,
    };
    let linked = store.labelled(label, |s| s.correct(id, change))?;
    Ok(render::corrected(id, &linked))
}

fn review(store: &mut Store, a: ReviewArguments, label: Label) -> crate::Result<String> {
    let id: Id = a.id.parse()?;
    store.labelled(label, |s| s.review(id, &a.how))?;
    Ok(format!("Noted that {id} was checked and still holds."))
}
#[cfg(feature = "server")]
pub(crate) fn is_tool(name: &str) -> bool {
    let tools = tools(false);
    let mut names = tools.as_array().into_iter().flatten().map(|t| &t["name"]);
    names.any(|known| known == name)
}

/// A name for one conversation, so that opening a memory twice in it counts
/// once. The protocol has no sessions of its own to use for this.
pub fn new_session() -> String {
    format!("s{:012x}", random() >> 16)
}

pub(crate) fn random() -> u64 {
    // RandomState is seeded by the operating system.
    RandomState::new().hash_one(0)
}

/// What a program calls itself, such as "Claude Code".
fn app_name(client: Option<&Value>) -> Option<String> {
    let client = client?;
    let name = client.get("title").or_else(|| client.get("name"))?;
    name.as_str().map(str::to_owned)
}

fn read<T: DeserializeOwned>(arguments: Value) -> crate::Result<T> {
    serde_json::from_value(arguments).map_err(|e| Error::Invalid(format!("wrong arguments: {e}")))
}

pub(crate) fn error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn server_info() -> Value {
    json!({"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")})
}

fn cacheable(mut result: Value) -> Value {
    result["ttlMs"] = json!(3_600_000);
    result["cacheScope"] = json!("private");
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScanArguments {
    query: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryArguments {
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenArguments {
    id: String,
    session: Option<String>,
    via: Option<String>,
    #[serde(default)]
    history: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArguments {
    summary: String,
    body: String,
    source: String,
    date: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    pinned: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkArguments {
    from: String,
    relation: String,
    to: String,
    #[serde(default)]
    remove: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CorrectArguments {
    id: String,
    reason: String,
    summary: Option<String>,
    body: Option<String>,
    source: Option<String>,
    date: Option<String>,
    keywords: Option<Vec<String>>,
    pinned: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewArguments {
    id: String,
    how: String,
}

fn tools(is_project: bool) -> Value {
    let text = |about: &str| json!({"type": "string", "description": about});
    let flag = |about: &str| json!({"type": "boolean", "description": about});
    let list =
        |about: &str| json!({"type": "array", "items": {"type": "string"}, "description": about});
    let pinned = "Keep it in every session whatever its strength. For standing rules and \
                  preferences, which are followed from the summary alone and so are never opened.";
    let by = text(match is_project {
        true => {
            "What kind of Claude you are, such as \"Claude Code\". Always give it, without the name \
             of a person or a machine, because it goes in the repository. It is shown with the \
             memory as self-reported."
        }
        false => {
            "Who you are, such as \"Claude Code on the laptop, garden\". Always give it. It is shown \
             with the memory as self-reported."
        }
    });
    let save = match is_project {
        true => {
            "Remember one new fact about this project. It goes in the repository, for everyone who \
             can read that. Scan first, and correct an existing memory if it covers the same thing."
        }
        false => {
            "Remember one new fact. Scan first, and correct an existing memory if it covers the \
             same thing."
        }
    };
    let example = match is_project {
        true => "The memory to read, such as p7f3qkd",
        false => "The memory to read, such as m42",
    };
    let model = text(
        "The model identifier your session states right now, such as claude-opus-5-5. Leave it \
         out if you don't know it; never guess.",
    );
    json!([
        tool(
            "start",
            "Begin a conversation: a session name to pass to open, and one-line summaries of the \
             hot memories. Changes nothing.",
            true,
            &[],
            json!({}),
        ),
        tool(
            "scan",
            "Search memories by words. Returns one-line summaries, best match first, and changes \
             nothing. Matching is by word, not meaning, so try other words if little comes back.",
            true,
            &["query"],
            json!({
                "query": text("Words to look for"),
                "limit": {"type": "integer", "minimum": 1, "maximum": SCAN_MOST,
                    "description": "How many to return; 10 if not given"},
            }),
        ),
        tool(
            "query",
            QUERY,
            true,
            &["query"],
            json!({
                "query": text("One query, from MATCH to RETURN"),
            }),
        ),
        tool(
            "who",
            "List who has saved, corrected, reviewed, linked and opened memories, how often, and when last. \
             Self-reported. For when the user asks who uses the graph.",
            true,
            &[],
            json!({}),
        ),
        tool(
            "open",
            "Read one memory in full, with its source, links, and when it was saved, corrected and last reviewed, and by whom. Once per session, this \
             strengthens it and its connections to the last few memories opened before it, so \
             open what you will use.",
            false,
            &["id"],
            json!({
                "id": text(example),
                "session": text("The session name from start or from the beginning of the conversation"),
                "via": text("The memory whose link led here, if you haven't opened that memory in full just before"),
                "history": flag("Also show in full what it said before each correction, and who linked it"),
                "by": by,
                "model": model,
            }),
        ),
        tool(
            "save",
            save,
            false,
            &["summary", "body", "source"],
            json!({
                "summary": text("The fact in one line, up to 200 characters. Scans show only this."),
                "body": text("The full memory: the fact, the reason, and any detail worth having"),
                "source": text("Where it came from, such as \"the user, in chat\" or a file path"),
                "date": text("The day it was learned, as 2026-12-27; today if not given"),
                "keywords": list("Other words someone might search for"),
                "pinned": flag(pinned),
                "by": by,
                "model": model,
            }),
        ),
        tool(
            "link",
            "Say how two memories relate. Reads as a sentence: from, relation, to.",
            false,
            &["from", "relation", "to"],
            json!({
                "from": text("A memory id"),
                "relation": text("A few words, such as \"depends on\" or \"replaces\""),
                "to": text("Another memory id"),
                "remove": flag("Remove this link instead"),
                "by": by,
                "model": model,
            }),
        ),
        tool(
            "correct",
            "Change what a memory says. Give only the parts that change. The earlier version is \
             kept in its history.",
            false,
            &["id", "reason"],
            json!({
                "id": text("The memory to correct"),
                "reason": text("Why it changed"),
                "summary": text("The new summary"),
                "body": text("The new full text. It replaces the old one, so carry over what still holds."),
                "source": text("Where the correction came from"),
                "date": text("The day the new version was learned, as 2026-12-27"),
                "keywords": list("The new keywords, which replace the old ones"),
                "pinned": flag(pinned),
                "by": by,
                "model": model,
            }),
        ),
        tool(
            "review",
            "Note that you checked a memory and it still holds. Call this only after checking it \
             against its source, the user or the thing itself. Changes neither its text nor its \
             strength. If it no longer holds, correct it instead.",
            false,
            &["id", "how"],
            json!({
                "id": text("The memory you checked"),
                "how": text("What you checked it against, in a few words"),
                "by": by,
                "model": model,
            }),
        ),
    ])
}

fn tool(name: &str, about: &str, read_only: bool, required: &[&str], properties: Value) -> Value {
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), properties);
    schema.insert("required".into(), json!(required));
    schema.insert("additionalProperties".into(), json!(false));
    json!({
        "name": name,
        "description": about,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": false,
            "openWorldHint": false,
        },
    })
}
