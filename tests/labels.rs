//! Who did what, on which model, and when a memory was last checked.

mod common;

use common::{Fixture, fact};
use memory_graph::mcp::Server;
use memory_graph::time::{Clock, DAY};
use memory_graph::{Correction, Error, Id, Label, Store, render};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const OLD_LOG: &str = include_str!("written-by-0.1.0.log");

fn label(by: &str, model: Option<&str>) -> Label {
    Label::new(Some(by), model, None)
}

fn reword(reason: &str, summary: &str) -> Correction {
    Correction {
        reason: reason.into(),
        summary: Some(summary.into()),
        ..Default::default()
    }
}

/// Everything there is to do, each by somebody else.
fn busy() -> (Fixture, Id, Id) {
    let mut f = Fixture::new();
    let desktop = || label("Claude Code on the desktop", Some("model-a"));
    let duet = || label("Duet, pottery channel", None);
    let save = |f: &mut Fixture, text| f.store.labelled(desktop(), |s| s.save(fact(text)));
    let kiln = save(&mut f, "The kiln fires at 1,240 degrees").unwrap().id;
    let glaze = save(&mut f, "The blue glaze needs slow firing").unwrap().id;
    f.clock.advance(DAY);
    let link = |s: &mut Store| s.link(glaze, "depends on", kiln);
    f.store.labelled(duet(), link).unwrap();
    let change = reword("The gauge was wrong", "The kiln fires at 1,220 degrees");
    let correct = |s: &mut Store| s.correct(kiln, change).map(drop);
    f.store.labelled(duet(), correct).unwrap();
    f.clock.advance(DAY);
    let review = |s: &mut Store| s.review(kiln, "the new gauge");
    f.store.labelled(desktop(), review).unwrap();
    (f, kiln, glaze)
}

#[test]
fn an_opened_memory_says_who_and_when() {
    let (mut f, kiln, glaze) = busy();
    let open = |f: &mut Fixture, id, history| {
        render::opened(&f.store.open(id, Some("a"), None).unwrap(), history)
    };
    let text = open(&mut f, kiln, false);
    for line in [
        "Learned: 2024-10-04\n",
        "Saved: 2024-10-04 by Claude Code on the desktop (model-a), self-reported\n",
        "Corrected: 2024-10-05 by Duet, pottery channel, self-reported (The gauge was wrong). Open",
        "Reviewed: 2024-10-06 by Claude Code on the desktop (model-a), self-reported (the new gauge)\n",
    ] {
        assert!(text.contains(line), "missing {line:?} in:\n{text}");
    }
    assert!(!text.contains("[linked"), "{text}");
    let text = open(&mut f, kiln, true);
    for part in [
        "Until 2024-10-05, when it was corrected by Duet, pottery channel, self-reported (",
        "[linked by Duet, pottery channel, self-reported]",
    ] {
        assert!(text.contains(part), "missing {part:?} in:\n{text}");
    }
    let text = open(&mut f, glaze, false);
    assert!(text.contains("Reviewed: not yet\n") && !text.contains("Corrected:"));

    let (memories, links) = f.store.everything().unwrap();
    let export = render::export(&memories, &links, f.clock.now());
    for part in [
        "- Saved: 2024-10-04 by Claude Code on the desktop (model-a)\n",
        "Corrected by Duet, pottery channel, self-reported because: The gauge was wrong",
        "made 2024-10-05 by Duet, pottery channel)",
        "- Reviewed: 2024-10-06 by Claude Code",
    ] {
        assert!(export.contains(part), "missing {part:?} in:\n{export}");
    }
}

#[test]
fn a_review_from_before_a_correction_says_so() {
    let (mut f, kiln, _) = busy();
    f.clock.advance(DAY);
    let change = reword("New elements", "The kiln fires at 1,260 degrees");
    f.store.correct(kiln, change).unwrap();
    let opened = f.store.open(kiln, None, None).unwrap();
    let text = render::opened(&opened, false);
    assert!(text.contains("(the new gauge), before the last correction\n"));
    f.clock.advance(DAY);
    f.store.review(kiln, "the manual").unwrap();
    let opened = f.store.open(kiln, None, None).unwrap();
    let text = render::opened(&opened, false);
    assert!(text.contains("Reviewed: 2024-10-08 (the manual)\n"));
}

#[test]
fn a_review_changes_nothing_else() {
    let (mut f, kiln, _) = busy();
    let (before, links) = f.store.everything().unwrap();
    let scan = f.store.scan("kiln gauge", 10).unwrap();
    f.store.review(kiln, "asked the potter").unwrap();
    let (mut after, links_after) = f.store.everything().unwrap();
    assert_eq!(f.store.scan("kiln gauge", 10).unwrap(), scan);
    let review = after[0].0.last_review.clone().unwrap();
    assert_eq!(review.how, "asked the potter");
    after[0].0.last_review = before[0].0.last_review.clone();
    assert_eq!((after, links_after), (before, links));

    let size = std::fs::metadata(f.log()).unwrap().len();
    assert!(f.store.review(kiln, " ").is_err());
    let missing = f.store.review(Id(99), "the manual");
    assert!(matches!(missing, Err(Error::NotFound(_))));
    assert_eq!(std::fs::metadata(f.log()).unwrap().len(), size);
}

/// The same work with and without labels comes out equally strong.
#[test]
fn labels_change_no_strength_tier_or_search() {
    let work = |by: &dyn Fn(usize) -> Label| {
        let mut f = Fixture::new();
        for n in 0..6 {
            let text = format!("The kiln has part number {n}");
            f.store.labelled(by(n), |s| s.save(fact(&text))).unwrap();
        }
        for n in 0..40 {
            f.clock.advance(DAY * 2);
            let (id, session) = (Id(n as u64 % 4 + 1), (n / 3).to_string());
            let open = |s: &mut Store| s.open(id, Some(&session), None);
            f.store.labelled(by(n), open).unwrap();
        }
        let (memories, links) = f.store.everything().unwrap();
        let memories: Vec<_> = memories.into_iter().map(|(m, t, s)| (m.id, t, s)).collect();
        let links: Vec<_> = links
            .into_iter()
            .map(|(l, s)| (l.from, l.to, l.uses.len(), s))
            .collect();
        (memories, links, f.store.scan("kiln part 3", 10).unwrap())
    };
    let plain = work(&|_| Label::default());
    let labelled = work(&|n| label(&format!("Claude {n}"), Some("model-a")));
    assert_eq!(plain, labelled);
    let model_words = work(&|_| label("kiln kiln part 3", Some("kiln")));
    assert_eq!(plain, model_words);
}

#[test]
fn a_label_covers_one_action_and_lasts_in_the_file() {
    let (mut f, ..) = busy();
    f.save("Nobody signed this");
    let failed = |s: &mut Store| s.save(fact("")).is_err();
    assert!(f.store.labelled(label("Somebody", None), failed));
    f.save("Nor this");
    let callers = f.store.callers().unwrap();
    assert_eq!(f.second_store().callers().unwrap(), callers);
    let names: Vec<String> = callers.iter().map(|(l, _)| l.to_string()).collect();
    // Latest first. The one whose save was refused isn't there.
    assert_eq!(names.len(), 3);
    assert_eq!(names[2], "Duet, pottery channel");
    let text = render::callers(&callers, false);
    for part in [
        "- Claude Code on the desktop (model-a): 2 saved, 0 corrected, 1 reviewed, 0 linked, 0 opened; last on 2024-10-06\n",
        "- Duet, pottery channel: 0 saved, 1 corrected, 0 reviewed, 1 linked, 0 opened; last on 2024-10-05\n",
        "- no label: 2 saved,",
        "self-reported",
    ] {
        assert!(text.contains(part), "missing {part:?} in:\n{text}");
    }
    // Labels outlast the rewrite that erasing a memory takes.
    f.store.forget(Id(4)).unwrap();
    let after = f.second_store().callers().unwrap();
    assert_eq!(after.len(), 3);
    assert_eq!(after.iter().map(|(_, t)| t.saved).sum::<usize>(), 3);
}

#[test]
fn odd_labels_are_tidied_not_refused() {
    let long = "é".repeat(500);
    let odd = Label::new(Some(" a\n\tb\u{7}c "), Some(&long), Some("  "));
    assert_eq!(odd.by.as_deref(), Some("a b c"));
    assert_eq!(odd.model.unwrap().chars().count(), 100);
    assert_eq!(odd.app, None);
}

/// `tests/written-by-0.1.0.log` was written by that version's own program.
#[test]
fn a_file_from_before_labels_still_opens() {
    let f = Fixture::new();
    std::fs::write(f.log(), OLD_LOG).unwrap();
    let mut store = Store::open_dir(f.folder.path()).unwrap();
    let (memories, links) = store.everything().unwrap();
    assert_eq!((memories.len(), links.len()), (3, 3));
    assert!(memories.iter().all(|(m, ..)| m.saved_by().is_empty()));
    assert_eq!(std::fs::read_to_string(f.log()).unwrap(), OLD_LOG);

    let text = render::opened(&store.open(Id(1), None, None).unwrap(), true);
    assert!(text.contains("Saved: 2026-12-27\n"), "{text}");
    assert!(text.contains("corrected (The gauge was wrong), it said"));
    assert!(text.contains("Reviewed: not yet"));
    assert!(!text.contains("self-reported"), "{text}");
    let callers = store.callers().unwrap();
    assert_eq!(callers.len(), 1);
    assert_eq!((callers[0].1.saved, callers[0].1.linked), (3, 1));

    // New work with labels goes in the same file.
    let review = |s: &mut Store| s.review(Id(1), "the gauge");
    store.labelled(label("Duet", None), review).unwrap();
    let mut again = Store::open_dir(f.folder.path()).unwrap();
    assert_eq!(again.callers().unwrap().len(), 2);
}

/// Version 0.1.0 refuses a whole file over one action it doesn't know, so
/// going back to it works only while there is none.
#[test]
fn nothing_new_is_written_that_the_first_version_would_refuse() {
    let (mut f, kiln, glaze) = busy();
    f.store.open(kiln, Some("a"), None).unwrap();
    f.store.open(glaze, Some("a"), None).unwrap();
    f.store.unlink(glaze, "depends on", kiln).unwrap();
    let file = std::fs::read_to_string(f.log()).unwrap();
    let mut actions = BTreeSet::new();
    for line in file.lines().skip(1) {
        let events: Vec<Value> = serde_json::from_str(&line[9..]).unwrap();
        for event in events {
            assert!(event["at"].is_i64());
            actions.insert(event["do"].as_str().unwrap().to_owned());
            if event["do"] == "correct" {
                assert!(event["id"].is_u64() && event["reason"].is_string());
            }
        }
    }
    let known = ["correct", "follow", "link", "open", "save", "unlink"];
    let known: BTreeSet<_> = known.map(str::to_owned).into();
    assert_eq!(actions, known);
}

fn call(server: &mut Server, tool: &str, arguments: Value, client: Option<Value>) -> String {
    let mut meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    if let Some(client) = client {
        meta["io.modelcontextprotocol/clientInfo"] = client;
    }
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": tool, "arguments": arguments, "_meta": meta}});
    let answer = server.handle(&request).unwrap();
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn claude_labels_its_calls() {
    let f = Fixture::new();
    let mut s = Server::new(f.store);
    let me = |mut arguments: Value| {
        arguments["by"] = json!("Claude Code on the laptop, garden");
        arguments["model"] = json!("model-a");
        arguments
    };
    let code = || Some(json!({"name": "claude-code", "title": "Claude Code", "version": "2"}));
    let fact = |text: &str| json!({"summary": text, "body": "b", "source": "a test"});
    call(&mut s, "save", me(fact("The kiln is hot")), code());
    call(&mut s, "save", fact("The clay is wet"), code());
    call(&mut s, "save", fact("The glaze is blue"), None);
    let change = json!({"id": "m2", "reason": "Dried", "body": "Dry."});
    call(&mut s, "correct", me(change), code());
    let link = json!({"from": "m1", "relation": "dries", "to": "m2"});
    call(&mut s, "link", me(link.clone()), code());
    let review = json!({"id": "m2", "how": "touched it"});
    call(&mut s, "review", me(review), code());
    let open = json!({"id": "m2", "session": "a", "history": true});
    let text = call(&mut s, "open", me(open), code());
    for part in [
        "by Claude Code, no label, self-reported\n",
        "by Claude Code on the laptop, garden (model-a), self-reported (Dried)",
        "by Claude Code on the laptop, garden (model-a), self-reported (touched it)",
    ] {
        assert!(text.contains(part), "missing {part:?} in:\n{text}");
    }
    let mut unlink = me(link);
    unlink["remove"] = json!(true);
    call(&mut s, "link", unlink, code());
    // Nothing about a label is a reason to turn a request down.
    for odd in [json!(5), json!(null), json!(""), json!("x".repeat(9000))] {
        let open = json!({"id": "m3", "by": odd, "model": odd});
        call(&mut s, "open", open, Some(json!("not an object")));
        call(&mut s, "scan", json!({"query": "kiln", "by": odd}), None);
    }
    let text = call(&mut s, "who", json!({}), None);
    let line = "- Claude Code on the laptop, garden (model-a): 1 saved, 1 corrected, 1 reviewed, 2 linked, 1 opened;";
    assert!(text.contains(line), "{text}");
    assert!(text.contains("- Claude Code, no label: 1 saved"), "{text}");
}

/// On the web one client's name must not end up on another's work.
#[test]
fn older_clients_are_named_only_while_connected() {
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "old app"}}});
    let save = |text: &str| {
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "save", "arguments": {"summary": text, "body": "b", "source": "a test"}}})
    };
    let mut f = Fixture::new();
    let mut s = Server::new(f.second_store());
    s.handle(&hello);
    s.handle(&save("Over a pipe"));
    s.handle_alone(&hello, true);
    s.handle_alone(&save("Over the web"), true);
    let (memories, _) = f.store.everything().unwrap();
    let apps: Vec<_> = memories
        .iter()
        .map(|(m, ..)| m.saved_by().app.as_deref())
        .collect();
    assert_eq!(apps, [Some("old app"), None]);
}
