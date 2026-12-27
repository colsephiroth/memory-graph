//! Links, search, corrections, forgetting and copies.

mod common;

use common::{Fixture, fact, reopen};
use memory_graph::time::{DAY, HOUR};
use memory_graph::{Correction, Error, Id, Link, NewMemory, Store, Tier, render};

const MINUTE: i64 = HOUR / 60;

/// Every link as text, with how many times it was used, the first being when it was made.
fn links(store: &mut Store) -> Vec<(String, usize)> {
    let (_, links) = store.everything().unwrap();
    let text = |l: &Link| format!("{} {} {}", l.from, l.relation, l.to);
    links.iter().map(|(l, _)| (text(l), l.uses.len())).collect()
}

fn link_strength(store: &mut Store, a: Id, b: Id) -> f64 {
    let (_, links) = store.everything().unwrap();
    let mut between = links
        .iter()
        .filter(|(l, _)| (l.from, l.to) == (a.min(b), a.max(b)));
    between.next().map_or(0.0, |(_, strength)| *strength)
}

#[test]
fn opening_two_memories_together_connects_them() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    let open = |f: &mut Fixture, id, session| {
        f.clock.advance(MINUTE);
        f.store.open(id, Some(session), None).unwrap().connected
    };
    // The first time makes a link, without being told of one.
    assert!(open(&mut f, glaze, "a").is_empty());
    assert_eq!(open(&mut f, kiln, "a"), [glaze]);
    assert_eq!(links(&mut f.store), [("m1 opened with m2".into(), 1)]);
    // Again in the same session adds nothing.
    assert!(open(&mut f, glaze, "a").is_empty());
    assert!(open(&mut f, kiln, "a").is_empty());

    // Other sessions strengthen the same link, in either order.
    let once = link_strength(&mut f.store, kiln, glaze);
    open(&mut f, kiln, "b");
    assert_eq!(open(&mut f, glaze, "b"), [kiln]);
    assert_eq!(links(&mut f.store), [("m1 opened with m2".into(), 2)]);
    let twice = link_strength(&mut f.store, kiln, glaze);
    assert!(twice > once);

    // Unused, it fades. Sessions that open only one of them don't help it.
    f.clock.advance(20 * DAY);
    open(&mut f, kiln, "c");
    let faded = link_strength(&mut f.store, kiln, glaze);
    assert!(faded < twice && faded > 0.0);
    assert_eq!(
        f.second_store().everything().unwrap(),
        f.store.everything().unwrap()
    );
}

#[test]
fn opening_together_strengthens_a_stated_link() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    let clay = f.save("The clay comes from the river");
    f.store.link(glaze, "depends on", kiln).unwrap();
    f.store.link(glaze, "is used on", clay).unwrap();
    f.store.open(glaze, Some("a"), None).unwrap();
    f.clock.advance(MINUTE);
    // `via` names the same memory, which still counts once.
    assert_eq!(
        f.store
            .open(kiln, Some("a"), Some(glaze))
            .unwrap()
            .connected,
        [glaze]
    );
    assert_eq!(
        links(&mut f.store),
        [
            ("m2 depends on m1".into(), 2),
            ("m2 is used on m3".into(), 1)
        ]
    );
    // The stronger link comes first.
    let opened = f.store.open(glaze, Some("b"), None).unwrap();
    let order: Vec<Id> = opened.neighbours.iter().map(|n| n.hit.id).collect();
    assert_eq!(order, [kiln, clay]);
}

#[test]
fn stating_a_link_takes_over_the_plain_one() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    for session in ["a", "b"] {
        f.store.open(kiln, Some(session), None).unwrap();
        f.store.open(glaze, Some(session), None).unwrap();
    }
    assert!(f.store.link(kiln, "opened with", glaze).is_err());
    f.store.link(glaze, "depends on", kiln).unwrap();
    assert_eq!(links(&mut f.store), [("m2 depends on m1".into(), 3)]);
    // Session b already counted.
    assert!(
        f.store
            .open(kiln, Some("b"), None)
            .unwrap()
            .connected
            .is_empty()
    );
    assert_eq!(
        f.store
            .open(kiln, Some("b"), Some(glaze))
            .unwrap()
            .connected,
        []
    );
}

#[test]
fn following_a_link_strengthens_it_without_a_session() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    f.store.open(glaze, None, None).unwrap();
    // With no session there is no telling what belongs together, and a `via`
    // with no link between the two makes none.
    assert!(
        f.store
            .open(kiln, None, Some(glaze))
            .unwrap()
            .connected
            .is_empty()
    );
    assert!(links(&mut f.store).is_empty());

    f.store.link(glaze, "depends on", kiln).unwrap();
    // The memory was counted already, and the link still can be.
    let opened = f.store.open(kiln, None, Some(glaze)).unwrap();
    assert!(!opened.counted);
    assert_eq!(opened.connected, [glaze]);
}

#[test]
fn a_long_session_does_not_connect_everything() {
    let mut f = Fixture::new();
    let ids: Vec<Id> = (0..30)
        .map(|n| f.save(&format!("Fact number {n}")))
        .collect();
    for id in &ids {
        f.clock.advance(MINUTE);
        f.store.open(*id, Some("a"), None).unwrap();
    }
    // Each to the three before it, out of 435 possible pairs.
    assert_eq!(links(&mut f.store).len(), 84);
    assert_eq!(f.store.stats().unwrap().together, 84);
    // Coming back to the session much later starts over.
    let later = f.save("Something else entirely");
    f.clock.advance(2 * HOUR);
    assert!(
        f.store
            .open(later, Some("a"), None)
            .unwrap()
            .connected
            .is_empty()
    );
}

#[test]
fn a_scan_follows_connections_once_a_second_session_bears_them_out() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let bill = f.save("Electricity costs less overnight");
    let clay = f.save("Clay comes from the river");
    let found = |f: &mut Fixture| -> Vec<Id> {
        f.store
            .scan("kiln", 10)
            .unwrap()
            .iter()
            .map(|h| h.id)
            .collect()
    };
    let together = |f: &mut Fixture, ids: [Id; 2], session: &str| {
        for id in ids {
            f.clock.advance(MINUTE);
            f.store.open(id, Some(session), None).unwrap();
        }
    };
    together(&mut f, [kiln, clay], "a");
    together(&mut f, [kiln, bill], "b");
    assert_eq!(found(&mut f), [kiln]);
    together(&mut f, [bill, kiln], "c");
    assert_eq!(found(&mut f), [kiln, bill]);
    together(&mut f, [clay, kiln], "d");
    // The more often used connection comes first, whichever memory is newer.
    together(&mut f, [bill, kiln], "e");
    assert_eq!(found(&mut f), [kiln, bill, clay]);

    // Turning up through a connection does nothing for the memory or the link.
    let before = f.store.everything().unwrap();
    found(&mut f);
    assert_eq!(f.store.everything().unwrap(), before);

    // Faded connections no longer bring anything along, but aren't erased.
    f.clock.advance(400 * DAY);
    assert_eq!(found(&mut f), [kiln]);
    assert_eq!(links(&mut f.store).len(), 2);
    let opened = f.store.open(kiln, Some("z"), None).unwrap();
    assert!(opened.neighbours.is_empty());
}

#[test]
fn search_ranks_by_relevance_not_strength() {
    let mut f = Fixture::new();
    let right = f.save("The kiln thermostat was replaced in spring");
    let popular = f.save("The kiln is in the back room");
    f.clock.advance(100 * DAY);
    for session in 0..30 {
        f.store
            .open(popular, Some(&session.to_string()), None)
            .unwrap();
    }
    let hits = f.store.scan("kiln thermostat", 10).unwrap();
    assert_eq!((hits[0].id, hits[0].tier), (right, Tier::Cold));
    assert_eq!((hits[1].id, hits[1].tier), (popular, Tier::Hot));
}

#[test]
fn search_reads_keywords_word_forms_and_links() {
    let mut f = Fixture::new();
    let kiln = f
        .store
        .save(NewMemory {
            keywords: vec!["oven".into()],
            ..fact("Firings happen on Mondays")
        })
        .unwrap()
        .id;
    let bill = f.save("Electricity costs less overnight");
    assert_eq!(f.store.scan("the OVEN", 10).unwrap()[0].id, kiln);
    assert_eq!(f.store.scan("fire monday", 10).unwrap()[0].id, kiln);
    assert_eq!(f.store.scan("the and of", 10).unwrap(), []);
    assert_eq!(f.store.scan("", 10).unwrap(), []);

    f.store.link(kiln, "is planned around", bill).unwrap();
    let hits = f.store.scan("oven", 10).unwrap();
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [kiln, bill]);
    assert!(hits[0].via.is_none() && hits[1].via.is_some());
}

#[test]
fn prompts_bring_up_warm_memories_only() {
    let mut f = Fixture::new();
    let cold = f.save("The kiln door sticks in winter");
    f.clock.advance(60 * DAY);
    let warm = f.save("The kiln door was oiled");
    f.clock.advance(10 * DAY);
    let hot = f.save("The kiln door is open");
    let ids = |hits: Vec<memory_graph::Hit>| hits.iter().map(|h| h.id).collect::<Vec<_>>();
    assert_eq!(
        ids(f.store.recall("why is the kiln door stuck?", 5).unwrap()),
        [warm]
    );
    // One shared word is not enough.
    assert_eq!(ids(f.store.recall("close the door", 5).unwrap()), []);
    let mut all = ids(f.store.scan("kiln door", 5).unwrap());
    all.sort();
    assert_eq!(all, [cold, warm, hot]);
}

#[test]
fn corrections_keep_the_earlier_version() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    let change = Correction {
        reason: "The gauge was wrong".into(),
        summary: Some("The kiln fires at 1,220 degrees".into()),
        ..Default::default()
    };
    let glaze = f.save("The blue glaze suits that heat");
    f.store.link(glaze, "depends on", id).unwrap();
    let aside = f.save("Clay comes from the river");
    f.store.open(aside, Some("a"), None).unwrap();
    f.store.open(id, Some("a"), None).unwrap();
    let strength = f.strength(id);
    let linked = f.store.correct(id, change).unwrap();
    assert_eq!(linked.len(), 1, "only links that say how they relate");
    assert_eq!(linked[0].hit.id, glaze);
    assert_eq!(f.strength(id), strength);
    assert_eq!(f.store.scan("1,220", 10).unwrap()[0].id, id);

    let opened = f.second_store().open(id, None, None).unwrap();
    assert_eq!(opened.memory.summary, "The kiln fires at 1,220 degrees");
    assert_eq!(
        opened.memory.history[0].summary,
        "The kiln fires at 1,240 degrees"
    );
    let before = "it said:\nThe kiln fires at 1,240 degrees\n";
    assert!(!render::opened(&opened, false).contains(before));
    assert!(render::opened(&opened, true).contains(before));
}

#[test]
fn saving_points_out_what_is_already_known() {
    let mut f = Fixture::new();
    let first = f.save("The kiln fires at 1,240 degrees");
    let saved = f
        .store
        .save(fact("The kiln fires at 1,220 degrees"))
        .unwrap();
    assert_eq!(saved.similar[0].id, first);
    let again = f.store.save(fact("The kiln fires at 1,240 degrees"));
    assert!(matches!(again, Err(Error::Invalid(why)) if why.contains("m1")));
}

#[test]
fn bad_requests_are_refused_and_log_nothing() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    let before = std::fs::read(f.log()).unwrap();
    let missing = Id(99);
    assert!(f.store.save(fact("")).is_err());
    assert!(f.store.save(fact("two\nlines")).is_err());
    assert!(f.store.save(fact(&"é".repeat(201))).is_err());
    assert!(
        f.store
            .save(NewMemory {
                source: " ".into(),
                ..fact("No source")
            })
            .is_err()
    );
    assert!(
        f.store
            .save(NewMemory {
                date: Some("today".into()),
                ..fact("Bad date")
            })
            .is_err()
    );
    assert!(
        f.store
            .save(NewMemory {
                body: "x".repeat(20_001),
                ..fact("Too long")
            })
            .is_err()
    );
    assert!(matches!(
        f.store.open(missing, None, None),
        Err(Error::NotFound(_))
    ));
    assert!(f.store.link(id, "knows", id).is_err());
    assert!(f.store.link(id, "knows", missing).is_err());
    assert!(f.store.unlink(id, "knows", missing).is_err());
    assert!(
        f.store
            .correct(
                id,
                Correction {
                    reason: "why".into(),
                    ..Default::default()
                }
            )
            .is_err()
    );
    assert_eq!(std::fs::read(f.log()).unwrap(), before);
    f.store.save(fact(&"é".repeat(200))).unwrap();
}

#[test]
fn forgetting_erases_it_from_the_file() {
    let mut f = Fixture::new();
    let kept = f.save("The kiln fires at 1,240 degrees");
    let secret = f.save("The spare key is under the xylophone");
    f.store.link(kept, "mentions", secret).unwrap();
    f.store.open(secret, Some("a"), Some(kept)).unwrap();
    let mut other = f.second_store();

    f.store.forget(secret).unwrap();
    let file = String::from_utf8(std::fs::read(f.log()).unwrap()).unwrap();
    assert!(!file.contains("xylophone"));
    for store in [&mut f.store, &mut other] {
        let (memories, links) = store.everything().unwrap();
        assert_eq!(
            memories.iter().map(|(m, ..)| m.id).collect::<Vec<_>>(),
            [kept]
        );
        assert!(links.is_empty());
        assert!(store.scan("xylophone", 10).unwrap().is_empty());
    }
    // Its id is not given to something else, even after starting again.
    drop(f.store);
    f.store = reopen(f.folder.path(), &f.clock);
    assert_eq!(f.save("Something new"), Id(3));
}

#[test]
fn a_backup_restores_everything() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    f.store.link(glaze, "depends on", kiln).unwrap();
    f.store.open(kiln, Some("a"), Some(glaze)).unwrap();
    let change = Correction {
        reason: "New recipe".into(),
        body: Some("Line one\n\n# Line \"two\" \u{1f3fa}".into()),
        ..Default::default()
    };
    f.store.correct(glaze, change).unwrap();
    let copy = f.folder.path().join("copy");
    f.store.backup(&copy).unwrap();
    assert!(f.store.backup(&copy).is_err(), "must not overwrite");
    let before = f.store.everything().unwrap();
    f.save("Saved after the backup");

    let empty = tempfile::tempdir().unwrap();
    Store::restore(&copy, empty.path()).unwrap();
    assert_eq!(reopen(empty.path(), &f.clock).everything().unwrap(), before);
    assert!(
        Store::restore(&copy, f.folder.path()).is_err(),
        "must not replace a store"
    );

    let mut bytes = std::fs::read(&copy).unwrap();
    bytes.truncate(bytes.len() - 5);
    std::fs::write(&copy, bytes).unwrap();
    let empty = tempfile::tempdir().unwrap();
    assert!(matches!(
        Store::restore(&copy, empty.path()),
        Err(Error::Damaged(_))
    ));
}

#[test]
fn daily_backups_keep_the_newest() {
    let mut f = Fixture::new();
    f.save("The kiln fires at 1,240 degrees");
    let folder = f.folder.path().join("backups");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("memory-notes.log"), "not a backup").unwrap();
    for day in 0..5 {
        f.save(&format!("Learned on day {day}"));
        // A second run on the same day changes nothing.
        for _ in 0..2 {
            let backup = f.store.backup_daily(&folder, 3).unwrap();
            assert_eq!(backup.memories, day + 2);
        }
        f.clock.advance(DAY);
    }
    let mut names: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let kept = [
        "memory-2024-10-06.log",
        "memory-2024-10-07.log",
        "memory-2024-10-08.log",
    ];
    assert_eq!(names, [&kept[..], &["memory-notes.log"]].concat());
    let empty = tempfile::tempdir().unwrap();
    let mut old = Store::restore(&folder.join(kept[0]), empty.path()).unwrap();
    assert_eq!(old.stats().unwrap().total(), 4);
}

#[test]
fn the_export_holds_everything() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs slow firing");
    f.store.link(glaze, "depends on", kiln).unwrap();
    f.store.open(kiln, Some("a"), None).unwrap();
    let change = Correction {
        reason: "The gauge was wrong".into(),
        summary: Some("The kiln fires at 1,220 degrees".into()),
        ..Default::default()
    };
    f.store.correct(kiln, change).unwrap();
    let (memories, links) = f.store.everything().unwrap();
    let text = render::export(&memories, &links, 20_000 * DAY);
    for part in [
        "## m1: The kiln fires at 1,220 degrees",
        "The full story of: The kiln fires at 1,240 degrees",
        "- Opened: 2024-10-04",
        "- Link: m2 depends on m1",
        "### Until 2024-10-04: The kiln fires at 1,240 degrees",
        "Corrected because: The gauge was wrong",
        "- Source: a test",
    ] {
        assert!(text.contains(part), "missing {part:?} in:\n{text}");
    }
}
