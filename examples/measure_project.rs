//! Measures a project's graph over a made-up year of use: the size of its
//! files, what they add to a git repository, how often two branches could be
//! merged by a program that doesn't know to keep both sides, and the time an
//! open takes.
//!
//! Run with `cargo run --release --example measure_project`. It needs git.

#[path = "common/year.rs"]
mod year;

use memory_graph::strength::Policy;
use memory_graph::time::{DAY, HOUR, ManualClock};
use memory_graph::{Id, Label, NewMemory, Store, mcp};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::Instant;
use year::{DAYS, Random, year};

/// The most memories one session opens.
const SESSION: usize = 5;
const TRIES: usize = 50;

fn git(at: &Path, arguments: &[&str]) -> String {
    let mut command = Command::new("git");
    command.args(["-c", "user.name=x", "-c", "user.email=x@example.com"]);
    let output = command.args(arguments).current_dir(at).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The size of everything git keeps, packed.
fn packed(at: &Path) -> u64 {
    git(at, &["gc", "-q", "--aggressive", "--prune=now"]);
    let counts = git(at, &["count-objects", "-v"]);
    let size = counts.lines().find_map(|l| l.strip_prefix("size-pack: "));
    size.unwrap().parse().unwrap()
}

/// About as long as a real one: 90 characters of summary and 500 of body.
fn memory(n: usize, random: &mut Random) -> NewMemory {
    let mut words = |count: usize| -> String {
        let word = |random: &mut Random| {
            let length = 2 + random.below(8);
            let letters = (0..length).map(|_| b"etaoinshrdlu"[random.below(12) as usize] as char);
            letters.collect::<String>()
        };
        let words: Vec<String> = (0..count).map(|_| word(random)).collect();
        words.join(" ")
    };
    NewMemory {
        summary: format!("{n} {}", words(13)),
        body: words(75),
        source: "the user, in chat".into(),
        date: None,
        keywords: vec![words(1), words(1)],
        pinned: false,
    }
}

/// How often a merge goes well without `merge=union`, when this many sessions
/// each opened a few memories on either side.
fn clean(at: &Path, ours: usize, theirs: usize, random: &mut Random) -> usize {
    let base = std::fs::read_to_string(at.join(".memory-graph/use.txt")).unwrap();
    let ids: Vec<&str> = base.split([' ', '\n']).filter(|w| w.len() == 7).collect();
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().join("graph");
    Store::make_project(&dir).unwrap();
    let file = dir.join("use.txt");
    std::fs::copy(
        at.join(".memory-graph/memories.jsonl"),
        dir.join("memories.jsonl"),
    )
    .unwrap();
    let mut side = |sessions: usize| {
        std::fs::write(&file, &base).unwrap();
        let mut store = Store::open_dir(&dir).unwrap();
        for _ in 0..sessions {
            let id: Id = ids[random.below(ids.len() as u64) as usize]
                .parse()
                .unwrap();
            store.open(id, Some(&mcp::new_session()), None).unwrap();
        }
        std::fs::read_to_string(&file).unwrap()
    };
    let mut clean = 0;
    for _ in 0..TRIES {
        let texts = [side(ours), base.clone(), side(theirs)];
        let names = ["ours", "base", "theirs"].map(|n| folder.path().join(n));
        for (name, text) in names.iter().zip(&texts) {
            std::fs::write(name, text).unwrap();
        }
        let merge = Command::new("git")
            .args(["merge-file", "-p", "-q"])
            .args(&names)
            .output()
            .unwrap();
        clean += usize::from(merge.status.success());
    }
    clean * 100 / TRIES
}

fn main() {
    let folder = tempfile::tempdir().unwrap();
    let (at, personal) = (folder.path().join("repo"), folder.path().join("personal"));
    std::fs::create_dir(&at).unwrap();
    git(&at, &["init", "-q"]);
    let empty = packed_after_commit(&at);
    Store::make_project(&at.join(".memory-graph")).unwrap();
    let clock = ManualClock::new(20_000 * DAY + 14 * HOUR);
    let open = |dir: &Path| Store::with(dir, Box::new(clock.clone()), Policy::default()).unwrap();
    let mut stores = [open(&at.join(".memory-graph")), open(&personal)];

    let mut random = Random(1);
    let mut by_day: BTreeMap<i64, Vec<(usize, bool)>> = BTreeMap::new();
    let all = year(1);
    for (n, days) in all.iter().enumerate() {
        for (i, day) in days.iter().enumerate() {
            by_day.entry(*day).or_default().push((n, i > 0));
        }
    }
    let empty_use = stores[0].stats().unwrap().project.unwrap().use_bytes;
    println!("size of an empty project graph: {} bytes", size(&at));
    let mut ids: [BTreeMap<usize, Id>; 2] = Default::default();
    let label = || {
        Label::new(
            Some("Claude Code on the laptop, garden"),
            Some("claude-opus-5-5"),
            Some("claude-code"),
        )
    };
    let (mut opens, mut sessions, mut time) = (0, 0, 0.0);
    for day in 0..DAYS {
        for (n, _) in by_day.get(&day).into_iter().flatten().filter(|d| !d.1) {
            let new = memory(*n, &mut random);
            for (store, ids) in stores.iter_mut().zip(&mut ids) {
                let new = NewMemory {
                    summary: new.summary.clone(),
                    body: new.body.clone(),
                    source: new.source.clone(),
                    keywords: new.keywords.clone(),
                    date: None,
                    pinned: false,
                };
                let saved = store.labelled(label(), |s| s.save(new)).unwrap();
                ids.insert(*n, saved.id);
            }
        }
        let opened = by_day.get(&day).into_iter().flatten().filter(|d| d.1);
        let opened: Vec<usize> = opened.map(|d| d.0).collect();
        for session in opened.chunks(SESSION) {
            let name = mcp::new_session();
            sessions += 1;
            for n in session {
                for (i, store) in stores.iter_mut().enumerate() {
                    let started = Instant::now();
                    let open = |s: &mut Store| s.open(ids[i][n], Some(&name), None).unwrap();
                    store.labelled(label(), open);
                    if i == 0 {
                        time += started.elapsed().as_secs_f64();
                        opens += 1;
                    }
                }
            }
        }
        git(&at, &["add", "-A"]);
        git(&at, &["commit", "-q", "--allow-empty", "-m", "x"]);
        clock.advance(DAY);
    }
    let [project, personal] = &mut stores;
    let stats = project.stats().unwrap();
    let used = stats.project.as_ref().unwrap().use_bytes;
    println!(
        "a year: {} memories, {opens} opens in {sessions} sessions, committed daily",
        stats.total()
    );
    println!("{:.1} ms for an open", time / opens as f64 * 1000.0);
    println!(
        "project: {} KB of facts, {} KB of use",
        (stats.bytes - used) / 1000,
        used / 1000
    );
    println!(
        "  {:.1} bytes of use for each open",
        (used - empty_use) as f64 / opens as f64
    );
    println!(
        "personal: {} KB for the same",
        personal.stats().unwrap().bytes / 1000
    );
    println!("git: {} KB with all 365 versions", packed(&at) - empty);
    for (ours, theirs) in [(1, 1), (3, 3), (3, 10), (10, 30)] {
        let clean = clean(&at, ours, theirs, &mut random);
        println!("{ours} and {theirs} new sessions: {clean}% merge without union");
    }
    let tidied = project.tidy().unwrap();
    let after = project.stats().unwrap().project.unwrap().use_bytes;
    println!(
        "tidy: {} lines, use from {} to {} KB",
        tidied.folded,
        used / 1000,
        after / 1000
    );
}

fn packed_after_commit(at: &Path) -> u64 {
    git(at, &["commit", "-q", "--allow-empty", "-m", "x"]);
    packed(at)
}

fn size(at: &Path) -> u64 {
    let files = ["memories.jsonl", "use.txt"].map(|f| at.join(".memory-graph").join(f));
    files.iter().map(|f| f.metadata().unwrap().len()).sum()
}
