//! Questions in Cypher: what they find, and what a mistake is told.

mod common;

use common::{Fixture, fact};
use memory_graph::mcp::Server;
use memory_graph::time::DAY;
use memory_graph::{Correction, Id, Label, NewMemory, render};
use serde_json::json;

/// m1 kiln, m2 glaze, m3 clay, m4 bowl, m5 a rule, on five days in a row from
/// 2024-10-04. The bowl depends on the glaze, and that on the kiln.
fn pottery() -> Fixture {
    let mut f = Fixture::new();
    let label = || Label::new(Some("Claude Code"), Some("model-a"), None);
    for (summary, words, pinned) in [
        (
            "The kiln fires at 1,240 degrees",
            vec!["cone", "heat"],
            false,
        ),
        (
            "The blue glaze needs slow firing",
            vec!["cobalt", "heat"],
            false,
        ),
        ("The clay comes from the river", vec![], false),
        ("Bowls are glazed twice", vec![], false),
        ("Answer in metric", vec![], true),
    ] {
        let new = NewMemory {
            keywords: words.into_iter().map(String::from).collect(),
            pinned,
            ..fact(summary)
        };
        f.store.labelled(label(), |s| s.save(new)).unwrap();
        f.clock.advance(DAY);
    }
    f.store.link(Id(4), "depends on", Id(2)).unwrap();
    f.store.link(Id(2), "depends on", Id(1)).unwrap();
    f.store.link(Id(4), "is made of", Id(3)).unwrap();
    f.store.review(Id(1), "the gauge").unwrap();
    let change = Correction {
        reason: "Moved".into(),
        source: Some("a walk".into()),
        ..Default::default()
    };
    f.store.correct(Id(3), change).unwrap();
    f.store.open(Id(1), Some("a"), None).unwrap();
    f.store.open(Id(3), Some("a"), None).unwrap();
    f
}

/// Each row as the text that is shown.
fn ask(f: &mut Fixture, query: &str) -> Vec<String> {
    let table = f.store.query(query);
    let table = table.unwrap_or_else(|e| panic!("{query}\n{e}"));
    table.rows.iter().map(|row| row.join(" | ")).collect()
}

#[test]
fn what_claude_is_likely_to_ask() {
    let mut f = pottery();
    for (query, expected) in [
        // One memory, given in three ways.
        (
            "MATCH (m:Memory {id: 'm1'}) RETURN m.summary",
            vec!["The kiln fires at 1,240 degrees"],
        ),
        (
            "match (m) where m.id = \"m3\" return m;",
            vec!["m3: The clay comes from the river"],
        ),
        (
            "MATCH (m) WHERE id(m) IN ['m4', 'm9'] RETURN id(m)",
            vec!["m4"],
        ),
        // Following links, forwards, backwards, either way and several at once.
        (
            "MATCH (a {id:'m4'})-[:DEPENDS_ON]->(b) RETURN b.id",
            vec!["m2"],
        ),
        (
            "MATCH (a {id:'m4'})-[:DEPENDS_ON*1..2]->(b) RETURN b.id ORDER BY b.id",
            vec!["m1", "m2"],
        ),
        (
            "MATCH (a {id:'m1'})<-[:DEPENDS_ON*]-(b) RETURN b.id ORDER BY b.id DESC",
            vec!["m4", "m2"],
        ),
        (
            "MATCH (b)-[:`depends on`*2]->(a) WHERE a.id = 'm1' RETURN b.id",
            vec!["m4"],
        ),
        (
            "MATCH (a {id:'m2'})--(b) RETURN b.id ORDER BY b.id",
            vec!["m1", "m4"],
        ),
        (
            "MATCH (a)-[:IS_MADE_OF|DEPENDS_ON]->(b) WHERE a.id='m4' RETURN b.id ORDER BY b.id",
            vec!["m2", "m3"],
        ),
        (
            "MATCH (a {id:'m1'})-[*1..3]-(b) RETURN DISTINCT b.id ORDER BY b.id",
            vec!["m2", "m3", "m4"],
        ),
        (
            "MATCH (a)-[r]->(b {id:'m3'}) RETURN type(r), r.made, r",
            vec!["is made of | 2024-10-09 | m4 is made of m3"],
        ),
        (
            "MATCH (a)-[:DEPENDS_ON]->(b)-[:DEPENDS_ON]->(c) RETURN a.id, b.id, c.id",
            vec!["m4 | m2 | m1"],
        ),
        (
            "MATCH (a)-[:DEPENDS_ON]->(b), (a)-[:IS_MADE_OF]->(c) RETURN b.id, c.id",
            vec!["m2 | m3"],
        ),
        (
            "MATCH (a)-[:DEPENDS_ON]->(b) MATCH (a)-[:IS_MADE_OF]->(c) RETURN b.id, c.id",
            vec!["m2 | m3"],
        ),
        (
            "MATCH p = (a {id:'m1'})-[*1..4]-(b {id:'m3'}) RETURN p, length(p) ORDER BY length(p) LIMIT 1",
            vec!["m1: m2 depends on m1, m4 depends on m2, m4 is made of m3 | 3"],
        ),
        (
            "MATCH p = (a)-[:DEPENDS_ON*2]->(b {id:'m1'}) RETURN nodes(p)",
            vec![
                "[m4: Bowls are glazed twice, m2: The blue glaze needs slow firing, m1: The kiln fires at 1,240 degrees]",
            ],
        ),
        // Connections from being opened together only when they are named.
        (
            "MATCH (a {id:'m1'})-[:OPENED_WITH]-(b) RETURN b.id",
            vec!["m3"],
        ),
        ("MATCH (m) WHERE NOT (m)--() RETURN m.id", vec!["m5"]),
        (
            "MATCH (m) WHERE NOT (m)-[:DEPENDS_ON]->() AND NOT m.pinned RETURN m.id ORDER BY m.id",
            vec!["m1", "m3"],
        ),
        (
            "MATCH (m) WHERE EXISTS { MATCH (m)-->(x) WHERE x.id = 'm3' } RETURN m.id",
            vec!["m4"],
        ),
        (
            "MATCH (m) WHERE exists((m)-->(:Memory {id: 'm1'})) RETURN m.id",
            vec!["m2"],
        ),
        // Filters.
        (
            "MATCH (m) WHERE m.reviewed IS NOT NULL RETURN m.id, m.reviewed",
            vec!["m1 | 2024-10-09"],
        ),
        (
            "MATCH (m) WHERE exists(m.corrected) RETURN m.id, m.source",
            vec!["m3 | a walk"],
        ),
        (
            "MATCH (m) WHERE m.learned < date('2024-10-06') RETURN m.id ORDER BY m.learned",
            vec!["m1", "m2"],
        ),
        (
            "MATCH (m) WHERE m.learned >= '2024-10-07' AND m.tier = 'hot' RETURN m.id ORDER BY m.id",
            vec!["m4", "m5"],
        ),
        (
            "MATCH (m) WHERE m.saved <= date() - duration({days: 4}) RETURN m.id ORDER BY m.id",
            vec!["m1", "m2"],
        ),
        (
            "MATCH (m) WHERE m.saved < date() - duration('P4D') RETURN m.id, date() - m.saved",
            vec!["m1 | 5 days"],
        ),
        (
            "MATCH (m) WHERE m.strength > 1.1 RETURN m.id, m.strength, m.opens ORDER BY m.strength DESC",
            vec!["m3 | 1.33 | 1", "m1 | 1.20 | 1"],
        ),
        (
            "MATCH (m) WHERE 0.3 < m.strength <= 0.5 RETURN m.id, round(m.strength, 1) ORDER BY m.id",
            vec!["m4 | 0.50"],
        ),
        (
            "MATCH (m) WHERE 'heat' IN m.keywords RETURN m.id, m.keywords ORDER BY m.id",
            vec!["m1 | [cone, heat]", "m2 | [cobalt, heat]"],
        ),
        (
            "MATCH (m) WHERE toLower(m.summary) CONTAINS 'glaze' OR m.summary STARTS WITH 'The k' RETURN m.id ORDER BY m.id",
            vec!["m1", "m2", "m4"],
        ),
        (
            "MATCH (m) WHERE m.body ENDS WITH 'river' AND (m.by = 'Claude Code' XOR m.pinned) RETURN m.id, m.model",
            vec!["m3 | model-a"],
        ),
        (
            "MATCH (m) WHERE m.pinned = true RETURN m.id // the rules",
            vec!["m5"],
        ),
        // Totals, sorting and paging.
        ("MATCH (m) RETURN count(*)", vec!["5"]),
        (
            "MATCH (m) WHERE m.id = 'm99' RETURN count(m), max(m.strength)",
            vec!["0 | null"],
        ),
        (
            "MATCH (a)-[r]->(b) RETURN r.relation AS relation, count(*) AS n ORDER BY n DESC, relation",
            vec!["depends on | 2", "is made of | 1"],
        ),
        (
            "MATCH (m)-->(x) RETURN m.id, count(x) AS links, collect(x.id) ORDER BY links DESC LIMIT 1",
            vec!["m4 | 2 | [m2, m3]"],
        ),
        (
            "MATCH (m) RETURN m.tier, avg(m.opens), sum(m.opens), min(m.learned) ORDER BY m.tier",
            vec![
                "hot | 0.50 | 2 | 2024-10-04",
                "warm | 0.00 | 0 | 2024-10-05",
            ],
        ),
        (
            "MATCH (m) RETURN m.id ORDER BY m.id SKIP 1 LIMIT 2",
            vec!["m2", "m3"],
        ),
        (
            "MATCH (m) RETURN m.id, coalesce(m.reviewed, 'never') ORDER BY m.reviewed, m.id LIMIT 2",
            vec!["m1 | 2024-10-09", "m2 | never"],
        ),
        (
            "MATCH (a)-->(b) WHERE a <> b AND a.strength < b.strength RETURN a.id, b.id ORDER BY a.id, b.id",
            vec!["m2 | m1", "m4 | m3"],
        ),
    ] {
        assert_eq!(ask(&mut f, query), expected, "{query}");
    }
}

#[test]
fn a_mistake_is_told_what_to_write_instead() {
    let mut f = pottery();
    for (query, expected) in [
        ("", "the query ends where MATCH"),
        ("MATCH (m)", "the query ends where RETURN"),
        (
            "MATCH (m) WHERE m.tier = 'hot' RETURN m LIMIT ten",
            "expected a whole number at \"ten\"",
        ),
        (
            "MATCH (m) RETURN m.importance",
            "a memory has no importance; it has id, summary",
        ),
        (
            "MATCH ()-[r]->() RETURN r.weight",
            "a link has no weight; it has relation",
        ),
        ("MATCH (m:Person) RETURN m", "there is no label Person"),
        ("MATCH (m) RETURN m.body", "open the memory"),
        ("MATCH (m) WHERE m.id = $id RETURN m", "no parameters"),
        (
            "MATCH (m) WHERE m.summary =~ '.*kiln.*' RETURN m",
            "use CONTAINS",
        ),
        (
            "MATCH (m) WHERE m.keywords CONTAINS 'heat' RETURN m",
            "'word' IN m.keywords",
        ),
        (
            "MATCH (m) WHERE m.id = m3 RETURN m",
            "put it in quotes: 'm3'",
        ),
        (
            "MATCH (m) WHERE m.learned > 'last week' RETURN m",
            "write it as '2026-12-27'",
        ),
        (
            "MATCH (m) WHERE m.strength > 'high' RETURN m",
            "a number can't be compared with text",
        ),
        (
            "MATCH (m) WHERE m.learned > date() - 30 RETURN m",
            "duration({days: 30})",
        ),
        (
            "MATCH (m) WHERE count(m) > 1 RETURN m",
            "a total can't be in WHERE",
        ),
        ("MATCH (a)-[r*1..2]->(b) RETURN r.relation", "name the path"),
        ("MATCH (a)-[*1..20]->(b) RETURN b", "up to 6 links"),
        (
            "MATCH (m) OPTIONAL MATCH (m)-->(x) RETURN m, x",
            "OPTIONAL MATCH isn't supported",
        ),
        (
            "OPTIONAL MATCH (m) RETURN m",
            "OPTIONAL MATCH isn't supported",
        ),
        ("MATCH (m) WITH m RETURN m", "WITH isn't supported"),
        (
            "MATCH p = shortestPath((a)-[*]-(b)) RETURN p",
            "ORDER BY length(p) LIMIT 1",
        ),
        ("MATCH (m) SET m.pinned = true", "only reads"),
        ("CREATE (m {summary: 'x'}) RETURN m", "only reads"),
        ("MATCH (m) DETACH DELETE m", "only reads"),
        (
            "MATCH (m) WHERE any(k IN m.keywords WHERE k = 'heat') RETURN m",
            "lists can't be gone through",
        ),
        (
            "MATCH (m) RETURN CASE WHEN m.pinned THEN 1 ELSE 0 END",
            "CASE isn't supported",
        ),
        (
            "MATCH (m) RETURN sqrt(m.strength)",
            "there is no function sqrt; there are id",
        ),
        (
            "MATCH (m) WHERE m.summary = 'kiln RETURN m",
            "is never closed",
        ),
        (
            "MATCH (m) RETURN m UNION MATCH (n) RETURN n",
            "UNION isn't supported",
        ),
    ] {
        let answer = f.store.query(query).map_err(|e| e.to_string());
        let error = answer.expect_err(query);
        assert!(error.contains(expected), "{query}\n{error}");
    }
}

#[test]
fn an_empty_answer_says_which_relations_there_are() {
    let mut f = pottery();
    let table = f.store.query("MATCH (a)-[:NEEDS]->(b) RETURN a").unwrap();
    let text = render::table(&table);
    assert!(
        text.contains("No link here reads \"needs\"") && text.contains("depends on, is made of"),
        "{text}"
    );
}

#[test]
fn a_query_changes_nothing() {
    let mut f = pottery();
    let before = std::fs::read(f.log()).unwrap();
    let everything = f.store.everything().unwrap();
    ask(&mut f, "MATCH (m) RETURN *");
    assert_eq!(std::fs::read(f.log()).unwrap(), before);
    assert_eq!(f.store.everything().unwrap(), everything);
}

#[test]
fn work_and_output_have_limits() {
    let mut f = Fixture::new();
    for n in 0..150 {
        f.save(&format!("{n} {}", "long ".repeat(35)));
    }
    // Each with the next 6, so there are very many paths.
    for n in 1..=150 {
        for step in 1..=6 {
            let other = (n + step - 1) % 150 + 1;
            f.store.link(Id(n), "is near", Id(other)).unwrap();
        }
    }
    let started = std::time::Instant::now();
    for query in [
        "MATCH (a)-[*1..6]-(b) RETURN count(*)",
        "MATCH (a), (b), (c), (d) RETURN count(*)",
        "MATCH (a), (b), (c) WHERE a.body CONTAINS 'x' OR b.body CONTAINS c.body RETURN a",
    ] {
        let error = f.store.query(query).unwrap_err().to_string();
        assert!(error.contains("too much to go through"), "{error}");
    }
    assert!(started.elapsed().as_secs() < 30);

    // Starting from one memory is little work, whichever end it is given at.
    for query in [
        "MATCH (a {id: 'm1'})-[:IS_NEAR*1..3]->(b) RETURN count(DISTINCT b)",
        "MATCH (b)<-[:IS_NEAR*1..3]-(a) WHERE a.id = 'm1' RETURN count(DISTINCT b)",
    ] {
        assert_eq!(ask(&mut f, query), ["18"]);
    }

    let text = render::table(&f.store.query("MATCH (m) RETURN m.id").unwrap());
    assert!(
        text.lines().count() == 27 && text.contains("125 more rows"),
        "{text}"
    );
    let text = render::table(&f.store.query("MATCH (m) RETURN m, m LIMIT 150").unwrap());
    assert!(text.len() < 13_000 && text.contains("didn't fit here"));

    // However oddly nested, it gets an answer.
    let deep = |n: usize| format!("{}1{}", "(".repeat(n), ")".repeat(n));
    let nots = "NOT ".repeat(380);
    let long = vec!["m.pinned"; 95].join(" OR ");
    for (condition, good) in [
        (format!("{} = 1", deep(190)), true),
        (format!("{} = 1", deep(5_000)), false),
        (format!("{nots} m.pinned"), true),
        (long, true),
    ] {
        let query = format!("MATCH (m) WHERE {condition} RETURN count(*)");
        assert_eq!(f.store.query(&query).is_ok(), good);
    }
}

#[test]
fn over_the_protocol() {
    let f = pottery();
    let mut server = Server::new(f.store);
    let mut call = |query: &str| {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "query", "arguments": {"query": query}, "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }}});
        let answer = server.handle(&request).unwrap()["result"].clone();
        (
            answer["content"][0]["text"].as_str().unwrap().to_owned(),
            answer["isError"] == true,
        )
    };
    let (text, failed) = call("MATCH (m) WHERE m.pinned RETURN m.id AS id, m.tier");
    assert_eq!((text.as_str(), failed), ("id | m.tier\nm5 | hot\n", false));
    assert!(call("MATCH (m) RETURN m.nothing").1);
}
