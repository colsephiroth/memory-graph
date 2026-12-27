//! Sudden stops, damage, and several processes at once.

mod common;

use common::{Fixture, fact, reopen};
use memory_graph::{Error, Id, Store};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn a_write_cut_off_anywhere_loses_only_itself() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    let clay = f.save("The clay comes from the river");
    f.store.link(glaze, "depends on", kiln).unwrap();
    // One write that opens a memory, follows a link and makes another.
    f.store.open(clay, Some("a"), None).unwrap();
    let before = f.store.everything().unwrap();
    let whole_until = std::fs::read(f.log()).unwrap().len();
    f.clock.advance(1000);
    f.store.open(kiln, Some("a"), Some(glaze)).unwrap();
    let file = std::fs::read(f.log()).unwrap();

    for cut in whole_until..file.len() {
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("memory.log");
        std::fs::write(&log, &file[..cut]).unwrap();
        let mut store = reopen(folder.path(), &f.clock);
        assert_eq!(store.everything().unwrap(), before, "cut at {cut}");
        assert_eq!(store.stats().unwrap().torn, cut > whole_until);
        // Reading leaves the file as it was found.
        assert_eq!(std::fs::read(&log).unwrap(), file[..cut]);

        // The next write clears the half line, keeps it aside, and lasts.
        store.save(fact("Saved after the stop")).unwrap();
        let after = store.everything().unwrap();
        assert!(!store.stats().unwrap().torn);
        assert_eq!(reopen(folder.path(), &f.clock).everything().unwrap(), after);
        let aside = std::fs::read(folder.path().join("memory.log.torn")).unwrap_or_default();
        assert_eq!(
            aside.strip_suffix(b"\n").unwrap_or_default(),
            &file[whole_until..cut]
        );
    }
}

#[test]
fn space_that_was_set_aside_but_never_filled_is_cleared() {
    let mut f = Fixture::new();
    f.save("The kiln fires at 1,240 degrees");
    let before = f.store.everything().unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(f.log())
        .unwrap();
    file.write_all(&[0; 4096]).unwrap();
    let mut store = f.second_store();
    assert_eq!(store.everything().unwrap(), before);
    store.save(fact("Saved after the stop")).unwrap();
    assert_eq!(f.second_store().stats().unwrap().hot, 2);
}

#[test]
fn damage_in_the_middle_is_refused_and_left_alone() {
    let mut f = Fixture::new();
    for n in 0..5 {
        f.save(&format!("Fact number {n}"));
    }
    let good = std::fs::read(f.log()).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    for at in [
        text.find("Fact number 0").unwrap(),
        text.find("Fact number 2").unwrap(),
        12,
    ] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        std::fs::write(f.log(), &bad).unwrap();
        assert!(matches!(
            Store::open_dir(f.folder.path()),
            Err(Error::Damaged(_))
        ));
        assert_eq!(std::fs::read(f.log()).unwrap(), bad);
    }
}

/// A file as the first version wrote it, before links were made by opening.
#[test]
fn files_from_the_first_version_still_open() {
    let events = [
        r#"{"format":1,"created":0,"generation":1,"next_id":1}"#,
        r#"[{"at":0,"do":"save","id":1,"summary":"Kiln","body":"b","source":"s","date":"2026-01-01"}]"#,
        r#"[{"at":0,"do":"save","id":2,"summary":"Glaze","body":"b","source":"s","date":"2026-01-01"}]"#,
        r#"[{"at":0,"do":"link","from":2,"to":1,"relation":"depends on"}]"#,
        r#"[{"at":0,"do":"open","id":1,"session":"a"},{"at":0,"do":"follow","from":2,"to":1,"session":"a"}]"#,
    ];
    let line = |json: &str| format!("{:08x} {json}\n", crc32fast::hash(json.as_bytes()));
    let f = Fixture::new();
    std::fs::write(f.log(), events.map(line).concat()).unwrap();
    let mut store = f.second_store();
    let (memories, links) = store.everything().unwrap();
    assert_eq!((memories.len(), links[0].0.uses.len()), (2, 2));
    // The session is still known to have used the link.
    assert!(
        store
            .open(Id(1), Some("a"), Some(Id(2)))
            .unwrap()
            .connected
            .is_empty()
    );
}

#[test]
fn stores_see_each_others_changes() {
    let mut f = Fixture::new();
    let mut other = f.second_store();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = other
        .save(fact("The blue glaze needs slow firing"))
        .unwrap()
        .id;
    assert_eq!((kiln, glaze), (Id(1), Id(2)));
    f.store.link(glaze, "depends on", kiln).unwrap();
    other.open(kiln, Some("a"), Some(glaze)).unwrap();
    assert_eq!(f.store.everything().unwrap(), other.everything().unwrap());
}

#[test]
fn many_processes_can_write_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let writers: Vec<_> = (0..8)
        .map(|w| {
            let path = folder.path().to_path_buf();
            std::thread::spawn(move || {
                for n in 0..25 {
                    // A new process every time, as the command line does.
                    let done = program(&path)
                        .args([
                            "save",
                            &format!("Writer {w} fact {n}"),
                            "body",
                            "--source",
                            "a test",
                        ])
                        .stdout(Stdio::null())
                        .status()
                        .unwrap();
                    assert!(done.success());
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let (memories, _) = Store::open_dir(folder.path())
        .unwrap()
        .everything()
        .unwrap();
    let summaries: HashSet<_> = memories.iter().map(|(m, ..)| &m.summary).collect();
    assert_eq!((memories.len(), summaries.len()), (200, 200));
}

/// Kills a server that is saving as fast as it can, at different moments, and
/// checks that everything it said was saved is there.
#[test]
fn nothing_reported_as_saved_is_lost_when_killed() {
    let folder = tempfile::tempdir().unwrap();
    let mut reported = HashSet::new();
    for round in 0..20 {
        let mut server = program(folder.path())
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = server.stdin.take().unwrap();
        let feeder = std::thread::spawn(move || {
            for n in 0.. {
                let call = serde_json::json!({
                    "jsonrpc": "2.0", "id": n, "method": "tools/call",
                    "params": {
                        "name": "save",
                        "arguments": {
                            "summary": format!("Round {round} fact {n}"),
                            "body": "x".repeat(6000),
                            "source": "a test",
                        },
                        "_meta": {
                            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                            "io.modelcontextprotocol/clientCapabilities": {},
                        },
                    },
                });
                if writeln!(input, "{call}").is_err() {
                    break;
                }
            }
        });
        let output = BufReader::new(server.stdout.take().unwrap());
        let reader = std::thread::spawn(move || {
            let mut saved = vec![];
            for line in output.lines().map_while(Result::ok) {
                let Ok(answer) = serde_json::from_str::<serde_json::Value>(&line) else {
                    break;
                };
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                saved.push(format!("Round {round} fact {}", answer["id"]));
            }
            saved
        });
        std::thread::sleep(Duration::from_millis(40 + round * 7));
        server.kill().unwrap();
        server.wait().unwrap();
        feeder.join().unwrap();
        reported.extend(reader.join().unwrap());

        let (memories, _) = Store::open_dir(folder.path())
            .unwrap()
            .everything()
            .unwrap();
        let stored: HashSet<_> = memories.into_iter().map(|(m, ..)| m.summary).collect();
        let lost: Vec<_> = reported.difference(&stored).collect();
        assert!(lost.is_empty(), "lost {lost:?}");
        // At most the one write in progress may be there without a report.
        assert!(stored.len() <= reported.len() + round as usize + 1);
    }
    assert!(
        reported.len() > 20,
        "the server was killed before it did anything"
    );
}

fn program(folder: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memory-graph"));
    command.arg("--dir").arg(folder);
    command
}
