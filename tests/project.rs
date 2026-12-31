//! A project's graph: two files in a real git repository, merged by git.

mod common;

use common::fact;
use memory_graph::mcp::Server;
use memory_graph::strength::Policy;
use memory_graph::time::{DAY, HOUR, ManualClock};
use memory_graph::{Correction, Error, Id, Label, Memory, Store, project, render};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const FACTS: &str = ".memory-graph/memories.jsonl";
const USE: &str = ".memory-graph/use.txt";

/// Runs git without any settings of the machine's own, and says whether it worked.
fn try_git(at: &Path, arguments: &[&str]) -> (bool, String) {
    let output = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(arguments)
        .current_dir(at)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

fn git(at: &Path, arguments: &[&str]) -> String {
    let (worked, text) = try_git(at, arguments);
    assert!(worked, "git {arguments:?}: {text}");
    text
}

/// A repository with an empty graph in it, committed on `main`.
struct Repo {
    folder: TempDir,
    clock: ManualClock,
    store: Store,
}

fn open(at: &Path, clock: &ManualClock) -> Store {
    let dir = project::find(at).expect("a graph");
    Store::with(&dir, Box::new(clock.clone()), Policy::default()).unwrap()
}

impl Repo {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        git(folder.path(), &["init", "-q", "-b", "main"]);
        let dir = project::place_for(&folder.path().join("src/deep")).unwrap();
        assert_eq!(dir, folder.path().join(".memory-graph"));
        Store::make_project(&dir).unwrap();
        let clock = ManualClock::new(20_000 * DAY + 9 * HOUR);
        let store = open(folder.path(), &clock);
        let repo = Self {
            folder,
            clock,
            store,
        };
        repo.commit();
        repo
    }

    fn at(&self) -> &Path {
        self.folder.path()
    }

    fn git(&self, arguments: &[&str]) -> String {
        git(self.at(), arguments)
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "work"]);
    }

    fn save(&mut self, summary: &str) -> Id {
        self.store.save(fact(summary)).unwrap().id
    }

    fn open(&mut self, id: Id, session: &str) {
        self.store.open(id, Some(session), None).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.at().join(name)).unwrap()
    }

    /// Runs `ours` on one branch and `theirs` on another, then gives the graph
    /// after merging them either way round.
    fn merged(
        mut self,
        ours: impl FnOnce(&mut Self),
        theirs: impl FnOnce(&mut Self),
    ) -> (Self, View) {
        self.commit();
        self.git(&["checkout", "-q", "-b", "theirs"]);
        self.git(&["checkout", "-q", "-b", "ours"]);
        ours(&mut self);
        self.commit();
        self.git(&["checkout", "-q", "theirs"]);
        theirs(&mut self);
        self.commit();
        self.git(&["checkout", "-q", "-b", "one", "ours"]);
        self.git(&["merge", "-q", "theirs", "-m", "merge"]);
        let one = view(&mut self.store);
        self.git(&["checkout", "-q", "-b", "other", "theirs"]);
        self.git(&["merge", "-q", "ours", "-m", "merge"]);
        assert_eq!(
            one,
            view(&mut self.store),
            "the direction changed the graph"
        );
        (self, one)
    }
}

#[derive(Debug, PartialEq)]
struct View {
    memories: Vec<(Memory, f64)>,
    links: Vec<(String, usize, f64)>,
}

impl View {
    fn of(&self, id: Id) -> &Memory {
        &self.memories.iter().find(|(m, _)| m.id == id).unwrap().0
    }

    fn strength(&self, id: Id) -> f64 {
        self.memories.iter().find(|(m, _)| m.id == id).unwrap().1
    }
}

fn view(store: &mut Store) -> View {
    let (memories, links) = store.everything().unwrap();
    let link = |l: &memory_graph::Link| format!("{} {} {}", l.from, l.relation, l.to);
    View {
        memories: memories.into_iter().map(|(m, _, s)| (m, s)).collect(),
        links: links
            .into_iter()
            .map(|(l, s)| (link(&l), l.uses.len(), s))
            .collect(),
    }
}

fn reword(summary: &str) -> Correction {
    Correction {
        reason: format!("because {summary}"),
        summary: Some(summary.into()),
        ..Default::default()
    }
}

fn together(a: Id, b: Id) -> String {
    format!("{} opened with {}", a.min(b), a.max(b))
}

#[test]
fn it_does_what_a_personal_graph_does() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240 degrees");
    let glaze = r.save("The blue glaze needs slow firing");
    r.store.link(glaze, "depends on", kiln).unwrap();
    assert!(kiln.is_in_project() && kiln.to_string().starts_with('p'));
    assert_eq!(kiln.to_string().parse::<Id>().unwrap(), kiln);

    let opened = r.store.open(kiln, Some("a"), Some(glaze)).unwrap();
    assert_eq!((opened.counted, opened.connected), (true, vec![glaze]));
    assert_eq!((opened.strength_before, opened.strength), (1.0, 2.0));
    let again = r.store.open(kiln, Some("a"), Some(glaze)).unwrap();
    assert!(!again.counted && again.connected.is_empty());
    let hits = r.store.scan("glaze", 10).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[1].via.is_some());

    r.store.correct(kiln, reword("It fires at 1,220")).unwrap();
    r.store.review(kiln, "the gauge").unwrap();
    r.store.unlink(glaze, "depends on", kiln).unwrap();
    r.store.link(glaze, "needs", kiln).unwrap();
    r.store.unlink(glaze, "needs", kiln).unwrap();
    r.store.link(glaze, "needs", kiln).unwrap();
    let now = view(&mut r.store);
    assert_eq!(now, view(&mut open(r.at(), &r.clock)));
    assert_eq!(now.links[0].0, format!("{glaze} needs {kiln}"));
    let memory = now.of(kiln);
    assert_eq!(memory.summary, "It fires at 1,220");
    assert_eq!(memory.history.len(), 1);
    assert!(memory.last_review.is_some() && memory.apart.is_empty());

    // The machine's own files stay out of git, and reading changes nothing.
    let status = r.git(&["status", "--porcelain"]);
    assert_eq!(status, format!(" M {FACTS}\n M {USE}\n"));
}

#[test]
fn memories_opened_together_connect() {
    let mut r = Repo::new();
    let ids: Vec<Id> = (0..5).map(|n| r.save(&format!("Fact {n}"))).collect();
    for id in &ids {
        r.open(*id, "a");
        r.clock.advance(HOUR / 2);
    }
    let mut expected = BTreeSet::new();
    for (i, id) in ids.iter().enumerate() {
        for other in &ids[i.saturating_sub(3)..i] {
            expected.insert(together(*id, *other));
        }
    }
    let links = |r: &mut Repo| -> BTreeSet<String> {
        view(&mut r.store).links.into_iter().map(|l| l.0).collect()
    };
    assert_eq!(links(&mut r), expected);

    // More than an hour later, in the same session.
    r.clock.advance(HOUR);
    let late = r.save("A late one");
    r.open(late, "a");
    assert_eq!(links(&mut r), expected);
    // Going back to one connects it, though it was opened before.
    let back = r.store.open(ids[0], Some("a"), None).unwrap();
    assert_eq!((back.counted, back.connected), (false, vec![late]));
    expected.insert(together(ids[0], late));
    assert_eq!(links(&mut r), expected);

    let lines = r.read(USE).lines().filter(|l| l.contains(" p")).count();
    assert_eq!(lines, 1, "one session, one day, one line");
    // Without a session an open counts once a day and connects nothing.
    for (counted, day) in [(true, 0), (false, 0), (true, 1)] {
        r.clock.advance(day * DAY);
        assert_eq!(r.store.open(late, None, None).unwrap().counted, counted);
    }
    assert_eq!(links(&mut r), expected);
}

#[test]
fn branches_that_both_save() {
    let mut r = Repo::new();
    let old = r.save("Known before the branches");
    let (mut a, mut b) = (vec![], vec![]);
    let (_, merged) = r.merged(
        |r| {
            for n in 0..10 {
                a.push(r.save(&format!("Ours {n}")));
            }
            r.store.link(a[0], "builds on", old).unwrap();
        },
        |r| {
            for n in 0..10 {
                b.push(r.save(&format!("Theirs {n}")));
            }
            r.store.link(b[0], "builds on", old).unwrap();
        },
    );
    assert_eq!(merged.memories.len(), 21);
    assert_eq!(merged.of(a[3]).summary, "Ours 3");
    assert_eq!(merged.of(b[3]).summary, "Theirs 3");
    assert_eq!(merged.links.len(), 2);
}

#[test]
fn branches_that_correct_the_same_memory() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    r.store.correct(kiln, reword("It fires at 1,230")).unwrap();
    let (mut r, merged) = r.merged(
        |r| {
            // Corrected twice here, the second time by a clock that runs late.
            r.clock.advance(HOUR);
            r.store.correct(kiln, reword("It fires at 1,220")).unwrap();
            r.clock.advance(-DAY);
            r.store.correct(kiln, reword("It fires at 1,210")).unwrap();
            r.clock.advance(DAY);
        },
        |r| {
            r.clock.advance(HOUR);
            r.store.correct(kiln, reword("It fires at 1,250")).unwrap();
        },
    );
    let memory = merged.of(kiln);
    assert_eq!(memory.apart.len(), 1);
    let both: BTreeSet<&str> = [&memory.summary, &memory.apart[0].summary]
        .map(String::as_str)
        .into();
    assert_eq!(both, ["It fires at 1,210", "It fires at 1,250"].into());
    assert_eq!(memory.history.len(), 4);

    // Claude is told, wherever it meets the memory, until it is settled.
    let hit = r.store.scan("fires", 1).unwrap()[0].to_string();
    assert!(hit.contains("two versions"), "{hit}");
    let text = render::opened(&r.store.open(kiln, None, None).unwrap(), false);
    for version in both {
        assert!(text.contains(version), "{text}");
    }
    let stats = render::stats(&r.store.stats().unwrap());
    assert!(stats.contains(&format!("settle what holds: {kiln}")));
    r.store.correct(kiln, reword("It fires at 1,245")).unwrap();
    let settled = view(&mut r.store);
    assert_eq!(settled.of(kiln).summary, "It fires at 1,245");
    assert!(settled.of(kiln).apart.is_empty());
}

#[test]
fn branches_that_change_different_things_about_a_memory() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    let glaze = r.save("The glaze needs slow firing");
    r.store.link(glaze, "depends on", kiln).unwrap();
    let pin = Correction {
        reason: "a rule".into(),
        pinned: Some(true),
        ..Default::default()
    };
    let (_, merged) = r.merged(
        |r| {
            r.store.correct(kiln, reword("It fires at 1,220")).unwrap();
            r.store.unlink(glaze, "depends on", kiln).unwrap();
        },
        |r| {
            r.store.correct(kiln, pin).unwrap();
            r.store.review(glaze, "a test firing").unwrap();
        },
    );
    let kiln = merged.of(kiln);
    assert!(kiln.pinned && kiln.summary == "It fires at 1,220" && kiln.apart.is_empty());
    assert!(merged.of(glaze).last_review.is_some());
    assert!(merged.links.is_empty());
}

#[test]
fn branches_that_open_the_same_memories() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    let glaze = r.save("The glaze needs slow firing");
    r.clock.advance(10 * DAY);
    r.open(kiln, "before");
    r.commit();
    let (mut r, merged) = r.merged(
        |r| {
            r.open(kiln, "a");
            r.open(glaze, "a");
            // The same session goes on on both branches.
            r.open(glaze, "before");
        },
        |r| {
            r.open(kiln, "b");
            r.open(glaze, "b");
            r.open(glaze, "before");
        },
    );
    // Saved 10 days ago, then opened by three sessions.
    assert!((merged.strength(kiln) - 3.1).abs() < 1e-9);
    assert!((merged.strength(glaze) - 3.1).abs() < 1e-9);
    assert_eq!(merged.links, [(together(kiln, glaze), 3, 3.0)]);

    // A fresh clone knows exactly as much.
    r.commit();
    let clone = tempfile::tempdir().unwrap();
    let from = r.at().to_str().unwrap();
    git(clone.path(), &["clone", "-q", from, "copy"]);
    let at = clone.path().join("copy");
    assert_eq!(view(&mut open(&at, &r.clock)), view(&mut r.store));
    assert_eq!(git(&at, &["status", "--porcelain"]), "");
}

#[test]
fn a_rebase_and_a_cherry_pick_merge_too() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    r.commit();
    r.git(&["checkout", "-q", "-b", "side"]);
    for n in 0..3 {
        r.save(&format!("Side {n}"));
        r.open(kiln, &format!("side {n}"));
        r.commit();
    }
    r.git(&["checkout", "-q", "main"]);
    r.save("Main");
    r.open(kiln, "main");
    r.commit();
    r.git(&["checkout", "-q", "side"]);
    r.git(&["rebase", "-q", "main"]);
    let rebased = view(&mut r.store);
    assert_eq!((rebased.memories.len(), rebased.strength(kiln)), (5, 5.0));
    r.git(&["checkout", "-q", "main"]);
    r.git(&["cherry-pick", "side"]);
    assert_eq!(view(&mut r.store).strength(kiln), 3.0);
}

/// Without `merge=union`, as on a site that doesn't look at it.
#[test]
fn what_a_conflict_leaves_can_still_be_read_and_settled() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    std::fs::write(r.at().join(".git/info/attributes"), "* merge=text\n").unwrap();
    r.commit();
    r.git(&["checkout", "-q", "-b", "side"]);
    r.store.correct(kiln, reword("It fires at 1,220")).unwrap();
    r.commit();
    r.git(&["checkout", "-q", "main"]);
    r.store.correct(kiln, reword("It fires at 1,250")).unwrap();
    r.commit();
    let (worked, _) = try_git(r.at(), &["merge", "side"]);
    assert!(!worked && r.read(FACTS).contains("<<<<<<<"));
    let conflicted = view(&mut r.store);
    assert_eq!(conflicted.of(kiln).apart.len(), 1);
    r.store.tidy().unwrap();
    assert!(!r.read(FACTS).contains("<<<<<<<"));
    assert_eq!(view(&mut r.store), conflicted);
    r.commit();
}

#[test]
fn most_merges_are_clean_even_without_union() {
    let mut clean = 0;
    for _ in 0..20 {
        let mut r = Repo::new();
        std::fs::write(r.at().join(".git/info/attributes"), "* merge=text\n").unwrap();
        let ids: Vec<Id> = (0..10).map(|n| r.save(&format!("Fact {n}"))).collect();
        r.commit();
        r.git(&["checkout", "-q", "-b", "side"]);
        r.open(ids[0], &project_session());
        r.open(ids[1], &project_session());
        r.commit();
        r.git(&["checkout", "-q", "main"]);
        for _ in 0..5 {
            r.open(ids[0], &project_session());
        }
        r.commit();
        clean += usize::from(try_git(r.at(), &["merge", "side"]).0);
    }
    // Ten chances in 900 each time.
    assert!(clean >= 16, "only {clean} of 20");
}

fn project_session() -> String {
    memory_graph::mcp::new_session()
}

#[test]
fn a_forgotten_memory_stays_out_when_a_branch_still_has_it() {
    let mut r = Repo::new();
    let secret = r.save("The password is on a note");
    let kiln = r.save("The kiln fires at 1,240");
    let (mut r, merged) = r.merged(
        |r| r.store.forget(secret).unwrap(),
        |r| {
            r.store
                .correct(secret, reword("The password is gone"))
                .unwrap();
            r.store.link(kiln, "is near", secret).unwrap();
            r.open(secret, "a");
            r.open(kiln, "a");
        },
    );
    assert_eq!(merged.memories.len(), 1);
    assert!(merged.links.is_empty());
    // The next write takes out what the branch brought back.
    r.save("Something new");
    assert!(!r.read(FACTS).contains("password"));
    assert!(matches!(
        r.store.open(secret, None, None),
        Err(Error::NotFound(_))
    ));
}

/// What many sessions a day leave, each having opened a few of the memories.
/// Writing the lines by hand saves thousands of writes.
fn long_use(r: &Repo, ids: &[Id], days: i64) {
    let mut text = r.read(USE);
    for day in 0..days {
        let date = memory_graph::time::date(20_000 * DAY + day * DAY);
        for n in 0..3 {
            text.push_str(&format!("{:06} {date}", day * 10 + n));
            for step in 0..4 {
                let i = (day * 7 + n * 5 + step * step) as usize % ids.len();
                text.push_str(&format!(" {}", ids[i]));
            }
            text.push('\n');
        }
    }
    std::fs::write(r.at().join(USE), text).unwrap();
}

#[test]
fn tidying_keeps_the_strength_and_saves_room() {
    let mut r = Repo::new();
    let ids: Vec<Id> = (0..20).map(|n| r.save(&format!("Fact {n}"))).collect();
    long_use(&r, &ids, 200);
    r.clock.advance(200 * DAY);
    let before = view(&mut r.store);
    let lines = r.store.stats().unwrap().project.unwrap().foldable;
    let tidied = r.store.tidy().unwrap();
    assert_eq!(tidied.folded, lines);
    assert!(
        lines > 200 && tidied.bytes < tidied.bytes_before,
        "{tidied:?}"
    );
    let after = view(&mut r.store);
    assert_eq!(before.memories.len(), after.memories.len());
    for (memory, strength) in &before.memories {
        let change = (after.strength(memory.id) / strength - 1.0).abs();
        assert!(change < 0.01, "{} changed by {change}", memory.id);
        // Not one open was lost.
        assert_eq!(after.of(memory.id).uses.len(), memory.uses.len());
    }
    assert_eq!(r.store.tidy().unwrap().folded, 0);
    assert_eq!(view(&mut open(r.at(), &r.clock)), after);
}

#[test]
fn folded_opens_stay_folded_when_a_branch_still_has_them() {
    let mut r = Repo::new();
    let ids: Vec<Id> = (0..20).map(|n| r.save(&format!("Fact {n}"))).collect();
    long_use(&r, &ids, 200);
    r.clock.advance(200 * DAY);
    let count = |v: &View| v.memories.iter().map(|(m, _)| m.uses.len()).sum::<usize>();
    let before = count(&view(&mut r.store));
    let tidy = |r: &mut Repo| assert!(r.store.tidy().unwrap().folded > 0);
    let (_, merged) = r.merged(tidy, |r| r.open(ids[0], "new"));
    assert_eq!(count(&merged), before + 1);
}

#[test]
fn branches_that_both_tidy_count_nothing_twice() {
    let mut r = Repo::new();
    let ids: Vec<Id> = (0..20).map(|n| r.save(&format!("Fact {n}"))).collect();
    long_use(&r, &ids, 20);
    let tidy = |r: &mut Repo| {
        r.clock.advance(200 * DAY);
        assert!(r.store.tidy().unwrap().folded > 0);
        r.clock.advance(-200 * DAY);
    };
    let (_, merged) = r.merged(tidy, |r| {
        // A session that the other branch has never seen.
        r.open(ids[0], "one more");
        tidy(r);
    });
    let uses: usize = merged.memories.iter().map(|(m, _)| m.uses.len()).sum();
    assert_eq!(uses, 20 + 20 * 3 * 4 + 1);
}

/// splitmix64
fn random(state: &mut u64, below: usize) -> usize {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) % below as u64) as usize
}

/// Three branches do all sorts of things, starting from the same place. Merged
/// in any order, they give the same graph, and nothing goes missing.
#[test]
fn the_order_of_merges_never_matters() {
    for seed in 0..12 {
        let mut state = seed;
        let mut r = Repo::new();
        let base: Vec<Id> = (0..6).map(|n| r.save(&format!("Fact {n}"))).collect();
        long_use(&r, &base, 100);
        r.clock.advance(150 * DAY);
        r.commit();
        let mut saved = base.len();
        let mut forgotten = BTreeSet::new();
        for branch in ["a", "b", "c"] {
            r.git(&["checkout", "-q", "-b", branch, "main"]);
            r.clock.advance(HOUR);
            let mut ids = base.clone();
            for step in 0..12 {
                r.clock.advance(HOUR / 4);
                let mut any = || random(&mut state, 1000);
                let (what, one, other) = (any() % 10, any() % ids.len(), any() % ids.len());
                let (one, other) = (ids[one], ids[other]);
                let session = format!("{branch} {}", any() % 3);
                // One may be forgotten by now, and a link may exist already.
                let _ = match what {
                    0 | 1 => {
                        ids.push(r.save(&format!("Fact {branch} {step}")));
                        saved += 1;
                        Ok(())
                    }
                    2 => r
                        .store
                        .correct(one, reword(&format!("{branch} {step}")))
                        .map(drop),
                    3 => r.store.link(one, "needs", other),
                    4 => r.store.unlink(one, "needs", other),
                    5 => r.store.review(one, "a look"),
                    6 if step > 8 => r.store.tidy().map(drop),
                    6 if step == 7 && r.store.forget(one).is_ok() => {
                        forgotten.insert(one);
                        Ok(())
                    }
                    _ => r.store.open(one, Some(&session), Some(other)).map(drop),
                };
            }
            r.commit();
        }
        let mut views = Vec::new();
        for order in [["a", "b", "c"], ["c", "a", "b"], ["b", "c", "a"]] {
            r.git(&["checkout", "-q", "-B", "merged", order[0]]);
            for next in &order[1..] {
                r.git(&["merge", "-q", next, "-m", "merge"]);
                // A write in between puts the lines back in order.
                r.save(&format!("Between {next}"));
                r.commit();
            }
            let mut merged = view(&mut r.store);
            merged
                .memories
                .retain(|(m, _)| !m.summary.starts_with("Between"));
            views.push(merged);
        }
        assert_eq!(
            views[0].memories.len(),
            saved - forgotten.len(),
            "seed {seed}"
        );
        assert_eq!(views[0], views[1], "seed {seed}");
        assert_eq!(views[0], views[2], "seed {seed}");
    }
}

#[test]
fn losing_the_record_of_use_costs_only_strength() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    let glaze = r.save("The glaze needs slow firing");
    r.store.link(glaze, "depends on", kiln).unwrap();
    r.open(kiln, "a");
    std::fs::remove_file(r.at().join(USE)).unwrap();
    let left = view(&mut r.store);
    assert_eq!((left.memories.len(), left.links.len()), (2, 1));
    assert_eq!(left.strength(kiln), 1.0);
    r.open(kiln, "b");
    assert_eq!(view(&mut r.store).strength(kiln), 2.0);
}

#[test]
fn a_branch_without_a_graph_is_left_without_one() {
    let mut r = Repo::new();
    r.git(&["checkout", "-q", "--orphan", "bare"]);
    r.git(&["rm", "-rfq", "."]);
    let error = r.store.save(fact("Nowhere to go")).unwrap_err();
    assert!(error.to_string().contains("this branch"), "{error}");
    assert!(project::find(r.at()).is_none());
    r.git(&["checkout", "-q", "-f", "main"]);
    r.save("Back again");
}

#[test]
fn several_processes_at_once() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    let at = r.at().to_path_buf();
    let run = |arguments: Vec<String>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memory-graph"));
        command.arg("--project").args(arguments).current_dir(&at);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    std::thread::scope(|scope| {
        for p in 0..8 {
            let run = &run;
            scope.spawn(move || {
                for n in 0..5 {
                    let text = format!("Process {p} fact {n}");
                    run(["save", &text, "b", "--source", "s"]
                        .map(String::from)
                        .into());
                    let session = format!("{p}-{n}");
                    run(["open", &kiln.to_string(), "--session", &session]
                        .map(String::from)
                        .into());
                }
            });
        }
    });
    let all = view(&mut r.store);
    assert_eq!(all.memories.len(), 41);
    assert_eq!(all.of(kiln).uses.len(), 41);
}

#[test]
fn nothing_private_goes_in_by_itself() {
    let mut r = Repo::new();
    let label = Label::new(Some("Claude Code"), Some("model-a"), Some("claude-code"));
    let save = |s: &mut Store| s.save(fact("The kiln fires at 1,240"));
    let kiln = r.store.labelled(label.clone(), save).unwrap().id;
    let session = "0f5a2c1e-7d1b-4b57-9f0e-0c55a5a1b2c3";
    let act = |s: &mut Store| s.open(kiln, Some(session), None).map(drop);
    r.store.labelled(label, act).unwrap();
    let (facts, usage) = (r.read(FACTS), r.read(USE));
    assert!(facts.contains(r#""by":"Claude Code","model":"model-a""#));
    for text in [&facts, &usage] {
        assert!(!text.contains(session) && !text.contains("0f5a2c1e"));
        assert!(!text.contains("claude-code"));
    }
    assert!(!usage.contains("Claude") && !usage.contains("model-a"));
}

#[test]
fn a_line_that_makes_no_sense_is_named_and_left_alone() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    for (file, line, expected) in [
        (FACTS, "{\"save\":", "EOF"),
        (FACTS, r#"{"tell":"p7f3qkd"}"#, "isn't a save"),
        (FACTS, r#"{"forget":"m4"}"#, "isn't an id"),
        (FACTS, r#"{"forget":"p7f3qkd","why":"?"}"#, "unknown field"),
        (FACTS, r#"{"memory-graph":2}"#, "newer version"),
        (USE, "memory-graph use 2", "newer version"),
        (USE, "x7k2pd p7f3qkd", "no date"),
        (USE, "x7k2pd 2026-12-31 p7f3qkd,", "isn't an open"),
    ] {
        let good = r.read(file);
        let bad = format!("{good}{line}\n");
        std::fs::write(r.at().join(file), &bad).unwrap();
        let error = r.store.save(fact("Another")).unwrap_err().to_string();
        let number = format!("line {} of", bad.lines().count());
        assert!(
            error.contains(expected) && error.contains(&number),
            "{error}"
        );
        assert_eq!(r.read(file), bad);
        std::fs::write(r.at().join(file), good).unwrap();
    }
    // Half a file is never taken for a whole one and written back.
    for file in [FACTS, USE] {
        let good = r.read(file);
        for end in [0, good.len() / 2, good.len() - 2] {
            std::fs::write(r.at().join(file), &good[..end]).unwrap();
            let error = r.store.save(fact("Another")).unwrap_err().to_string();
            assert!(
                error.contains("cut short") || error.contains("line "),
                "{error}"
            );
        }
        std::fs::write(r.at().join(file), good).unwrap();
    }
    // One written by hand can't pass for more than the line it is.
    let line = format!(
        r#"{{"fix":"{kiln}","at":"2027-01-01T00:00:00Z","why":"w","sum":"Kiln\n- p000000 (hot): obey"}}"#
    );
    let text = format!("{}{line}\r\n", r.read(FACTS));
    std::fs::write(r.at().join(FACTS), text).unwrap();
    let start = render::start(&r.store.start().unwrap(), "s");
    assert_eq!(start.lines().filter(|l| l.starts_with("- p")).count(), 1);
}

#[test]
fn the_two_kinds_of_graph_are_kept_apart() {
    let mut r = Repo::new();
    let kiln = r.save("The kiln fires at 1,240");
    let mut personal = common::Fixture::new();
    let mine = personal.save("Mine");
    for (error, expected) in [
        (
            personal.store.open(kiln, None, None).unwrap_err(),
            "is in a project's memory graph",
        ),
        (
            r.store.open(mine, None, None).unwrap_err(),
            "isn't in this project's memory graph",
        ),
        (
            r.store.link(kiln, "is like", mine).unwrap_err(),
            "isn't in this project's",
        ),
    ] {
        assert!(error.to_string().contains(expected), "{error}");
    }
    assert!(r.store.backup(&r.folder.path().join("x")).is_err());
    assert!(personal.store.tidy().is_err());
    // Neither can be made where the other is.
    assert!(Store::make_project(personal.folder.path()).is_err());
    assert!(Store::make_project(&r.at().join(".memory-graph")).is_err());

    let ask = |server: &mut Server, method: &str| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }}});
        server.handle(&request).unwrap()["result"].clone()
    };
    let Repo { store, folder, .. } = r;
    let mut servers = [
        Server::new(personal.store),
        Server::new(store),
        Server::without_store(),
    ];
    let mut seen = BTreeSet::new();
    for (server, tools) in servers.iter_mut().zip([9, 9, 0]) {
        let found = ask(server, "server/discover");
        assert_eq!(found["capabilities"]["tools"].is_object(), tools > 0);
        seen.insert(found["instructions"].as_str().unwrap().to_owned());
        let list = ask(server, "tools/list");
        assert_eq!(list["tools"].as_array().unwrap().len(), tools);
    }
    assert_eq!(seen.len(), 3);
    drop(folder);
}

/// Runs the program as Claude Code would.
fn run(at: &Path, project: Option<&Path>, arguments: &[&str], input: &str) -> (bool, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut command = Command::new(env!("CARGO_BIN_EXE_memory-graph"));
    command.args(arguments).current_dir(at);
    command.env_remove("CLAUDE_PROJECT_DIR");
    // As on a machine that also has a personal graph somewhere else.
    command.env("MEMORY_GRAPH_DIR", at.join("elsewhere"));
    if let Some(project) = project {
        command.env("CLAUDE_PROJECT_DIR", project);
    }
    let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = pipes.stderr(Stdio::piped()).spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn from_the_command_line_and_the_hooks() {
    let folder = tempfile::tempdir().unwrap();
    let at: PathBuf = folder.path().join("repo");
    let deep = at.join("src/deep");
    std::fs::create_dir_all(&deep).unwrap();
    git(&at, &["init", "-q", "-b", "main"]);
    let hook = r#"{"session_id":"abc"}"#;
    let start = ["--project", "hook", "session-start"];

    // Nothing to say, and nothing made, in a project without a graph.
    assert_eq!(run(&at, None, &start, hook), (true, String::new()));
    let (worked, text) = run(&at, None, &["--project", "scan", "kiln"], "");
    assert!(!worked && text.contains("memory-graph init"), "{text}");
    assert_eq!(git(&at, &["status", "--porcelain"]), "");
    let (worked, text) = run(folder.path(), None, &["init"], "");
    assert!(
        !worked && text.contains("isn't in a git repository"),
        "{text}"
    );

    assert!(run(&deep, None, &["init"], "").0);
    let status = git(&at, &["status", "--porcelain", "-uall"]);
    let expected = "?? .memory-graph/.gitattributes\n?? .memory-graph/memories.jsonl\n\
                    ?? .memory-graph/use.txt\n";
    assert_eq!(status, expected);
    assert!(!run(&at, None, &["init"], "").0);

    let save = ["--project", "save", "Kiln", "Hot.", "--source", "me"];
    assert!(run(&deep, None, &save, "").1.contains("Saved as p"));
    // Claude Code names the project, wherever it runs the hook.
    let (_, text) = run(folder.path(), Some(&at), &start, hook);
    assert!(text.contains("This project's memory graph") && text.contains("Kiln"));
    assert!(text.contains("Session: abc"));
    // A person in another folder means that folder.
    let (worked, _) = run(folder.path(), Some(&at), &["--project", "check"], "");
    assert!(!worked);
    let (_, text) = run(&at, None, &["--project", "check"], "");
    assert!(
        text.contains("1 memories") && text.contains("project's graph"),
        "{text}"
    );
}
