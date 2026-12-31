//! The protocol, for clients from before and after the 2026-07-28 revision.

mod common;

use common::Fixture;
use memory_graph::mcp::Server;
use serde_json::{Value, json};

fn modern(method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

/// The folder lasts as long as the first value does.
fn server() -> (tempfile::TempDir, Server) {
    let f = Fixture::new();
    (f.folder, Server::new(f.store))
}

/// Calls a tool and returns its text and whether it failed.
fn call(server: &mut Server, tool: &str, arguments: Value) -> (String, bool) {
    let request = modern("tools/call", json!({"name": tool, "arguments": arguments}));
    let answer = server.handle(&request).unwrap();
    let result = &answer["result"];
    assert_eq!(result["resultType"], "complete", "{answer}");
    (
        result["content"][0]["text"].as_str().unwrap().into(),
        result["isError"] == true,
    )
}

#[test]
fn a_whole_conversation() {
    let (_folder, mut s) = server();
    let (start, _) = call(&mut s, "start", json!({}));
    let session = start
        .split("Session: ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();

    let kiln = json!({"summary": "The kiln fires at 1,240 degrees", "body": "Cone 6.", "source": "a test"});
    assert!(call(&mut s, "save", kiln).0.contains("Saved as m1"));
    let glaze = json!({"summary": "The blue glaze needs slow firing", "body": "60 an hour.",
        "source": "a test", "date": "2026-01-02", "keywords": ["cobalt"], "pinned": true});
    assert!(call(&mut s, "save", glaze).0.contains("Saved as m2"));
    call(
        &mut s,
        "link",
        json!({"from": "m2", "relation": "depends on", "to": "m1"}),
    );

    let (scan, _) = call(&mut s, "scan", json!({"query": "cobalt"}));
    assert!(
        scan.contains("m2 (2026-01-02, hot, pinned)") && scan.contains("m2 depends on m1"),
        "{scan}"
    );
    assert!(
        !scan.contains("60 an hour"),
        "a scan must not show the body"
    );

    let (open, _) = call(
        &mut s,
        "open",
        json!({"id": "m1", "session": session, "via": "m2"}),
    );
    assert!(
        open.contains("Cone 6.") && open.contains("up from 1.00"),
        "{open}"
    );
    let (again, _) = call(&mut s, "open", json!({"id": "m1", "session": session}));
    assert!(again.contains("already counted"), "{again}");

    let change = json!({"id": "m1", "reason": "New elements", "body": "Cone 7."});
    assert!(!call(&mut s, "correct", change).1);
    let (start, _) = call(&mut s, "start", json!({}));
    assert!(start.contains("- m1") && !start.contains("Cone"), "{start}");
    let gone = json!({"from": "m2", "relation": "depends on", "to": "m1", "remove": true});
    assert!(!call(&mut s, "link", gone).1);
}

#[test]
fn mistakes_come_back_as_text_to_learn_from() {
    let (_folder, mut s) = server();
    for (tool, arguments, expected) in [
        ("open", json!({"id": "m9"}), "no memory m9"),
        ("open", json!({"id": "nine"}), "ids look like m42"),
        ("open", json!({}), "missing field `id`"),
        (
            "scan",
            json!({"query": "a", "sort": "strength"}),
            "unknown field `sort`",
        ),
        (
            "save",
            json!({"summary": "s", "body": "b"}),
            "missing field `source`",
        ),
    ] {
        let (text, failed) = call(&mut s, tool, arguments);
        assert!(failed && text.contains(expected), "{text}");
    }
}

#[test]
fn modern_clients() {
    let (_folder, mut s) = server();
    let found = s.handle(&modern("server/discover", json!({}))).unwrap();
    assert_eq!(found["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(found["result"]["resultType"], "complete");
    assert!(found["result"]["ttlMs"].is_number() && found["result"]["cacheScope"].is_string());

    let list = s.handle(&modern("tools/list", json!({}))).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    let read_only: Vec<_> = tools
        .iter()
        .filter(|t| t["annotations"]["readOnlyHint"] == true)
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools.len(), 9);
    assert_eq!(read_only, ["start", "scan", "query", "who"]);

    let code =
        |s: &mut Server, request: Value| s.handle(&request).unwrap()["error"]["code"].clone();
    let mut newer = modern("tools/list", json!({}));
    newer["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2030-01-01");
    assert_eq!(code(&mut s, newer), -32022);
    let mut bare = modern("tools/list", json!({}));
    bare["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    assert_eq!(code(&mut s, bare), -32602);
    assert_eq!(
        code(
            &mut s,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        ),
        -32602
    );
    assert_eq!(
        code(&mut s, modern("tools/call", json!({"name": "delete"}))),
        -32602
    );
    assert_eq!(code(&mut s, modern("ping", json!({}))), -32601);
}

#[test]
fn older_clients() {
    let input = [
        r#"{"jsonrpc":"2.0","id":0,"method":"server/discover"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "",
        "not json",
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":"three","method":"tools/call","params":{"name":"scan","arguments":{"query":"kiln"}}}"#,
    ]
    .join("\n");
    let mut output = Vec::new();
    let (_folder, mut s) = server();
    s.serve(input.as_bytes(), &mut output).unwrap();
    let answers: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 5);
    assert!(answers[0]["error"].is_object());
    assert_eq!(answers[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(answers[2]["error"]["code"], -32700);
    assert_eq!(answers[3]["result"], json!({}));
    assert_eq!(answers[4]["id"], "three");
    assert_eq!(answers[4]["result"]["isError"], false);
}
