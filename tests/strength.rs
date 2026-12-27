//! Strengthening, fading and tiers.

mod common;

use common::{Fixture, fact};
use memory_graph::strength::Policy;
use memory_graph::time::{DAY, HOUR};
use memory_graph::{Correction, NewMemory, Tier};

#[test]
fn opening_strengthens() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    f.clock.advance(10 * DAY);
    let opened = f.store.open(id, Some("a"), None).unwrap();
    assert!(opened.counted);
    assert!(opened.strength > opened.strength_before);
    assert_eq!(
        opened.memory.body,
        "The full story of: The kiln fires at 1,240 degrees"
    );
    assert_eq!(f.strength(id), opened.strength);
}

#[test]
fn reading_without_opening_changes_nothing() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln fires at 1,240 degrees");
    let glaze = f.save("The blue glaze needs a slow kiln");
    f.store.link(glaze, "depends on", kiln).unwrap();
    f.clock.advance(5 * DAY);

    let file = std::fs::read(f.log()).unwrap();
    let before = f.store.everything().unwrap();
    for _ in 0..50 {
        assert_eq!(f.store.scan("kiln", 10).unwrap().len(), 2);
        f.store.recall("which kiln fires the glaze", 5).unwrap();
        f.store.start().unwrap();
        f.store.stats().unwrap();
    }
    f.store.backup(&f.folder.path().join("copy")).unwrap();
    assert_eq!(f.store.everything().unwrap(), before);
    assert_eq!(std::fs::read(f.log()).unwrap(), file);
}

#[test]
fn a_session_counts_once() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    assert!(f.store.open(id, Some("a"), None).unwrap().counted);
    let strength = f.strength(id);

    assert!(!f.store.open(id, Some("a"), None).unwrap().counted);
    assert_eq!(f.strength(id), strength);
    // It stays the same session however long it runs, and in another process.
    f.clock.advance(3 * DAY);
    assert!(!f.second_store().open(id, Some("a"), None).unwrap().counted);
    assert!(f.store.open(id, Some("b"), None).unwrap().counted);
}

#[test]
fn opens_without_a_session_count_once_in_four_hours() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    assert!(f.store.open(id, None, None).unwrap().counted);
    f.clock.advance(3 * HOUR);
    assert!(!f.store.open(id, None, None).unwrap().counted);
    assert!(!f.store.open(id, Some("a"), None).unwrap().counted);
    f.clock.advance(2 * HOUR);
    assert!(f.store.open(id, None, None).unwrap().counted);
}

#[test]
fn unused_memories_fade_through_the_tiers_and_stay() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    let mut last = f.strength(id);
    assert_eq!(f.tier(id), Tier::Hot);
    f.clock.advance(2 * DAY);
    assert_eq!(f.tier(id), Tier::Hot);
    for (days, tier) in [
        (2, Tier::Warm),
        (40, Tier::Warm),
        (2, Tier::Cold),
        (3650, Tier::Cold),
    ] {
        f.clock.advance(days * DAY);
        assert_eq!(f.tier(id), tier);
        let now = f.strength(id);
        assert!(now < last && now > 0.0);
        last = now;
    }
    // Ten years on it can still be found, read and brought back.
    assert_eq!(f.store.scan("kiln", 10).unwrap()[0].id, id);
    f.store.open(id, Some("a"), None).unwrap();
    assert_eq!(f.tier(id), Tier::Hot);
}

#[test]
fn more_use_lasts_longer() {
    let mut f = Fixture::new();
    let often = f.save("Opened often");
    let once = f.save("Opened once");
    f.store.open(once, Some("0"), None).unwrap();
    for session in 0..6 {
        f.store
            .open(often, Some(&session.to_string()), None)
            .unwrap();
        f.clock.advance(DAY);
    }
    f.clock.advance(4 * DAY);
    assert_eq!((f.tier(often), f.tier(once)), (Tier::Hot, Tier::Warm));
    f.clock.advance(110 * DAY);
    assert_eq!((f.tier(often), f.tier(once)), (Tier::Warm, Tier::Cold));
}

#[test]
fn the_hot_tier_has_a_limit() {
    let policy = Policy {
        hot_limit: 3,
        ..Policy::default()
    };
    let mut f = Fixture::with_policy(policy);
    let ids: Vec<_> = (0..5)
        .map(|n| f.save(&format!("Fact number {n}")))
        .collect();
    f.store.open(ids[0], Some("a"), None).unwrap();
    let start = f.store.start().unwrap();
    let hot: Vec<_> = start.hot.iter().map(|hit| hit.id).collect();
    // The strongest first, then the newest.
    assert_eq!(hot, [ids[0], ids[4], ids[3]]);
    assert_eq!((start.warm, start.cold), (2, 0));
}

#[test]
fn pinned_memories_stay_hot_without_gaining_strength() {
    let mut f = Fixture::new();
    let rule = f
        .store
        .save(NewMemory {
            pinned: true,
            ..fact("Never fire on Sundays")
        })
        .unwrap()
        .id;
    let other = f.save("The kiln fires at 1,240 degrees");
    f.clock.advance(400 * DAY);
    assert_eq!((f.tier(rule), f.tier(other)), (Tier::Hot, Tier::Cold));
    assert_eq!(f.strength(rule), f.strength(other));

    let unpin = Correction {
        reason: "over".into(),
        pinned: Some(false),
        ..Default::default()
    };
    f.store.correct(rule, unpin).unwrap();
    assert_eq!(f.tier(rule), Tier::Cold);
}

#[test]
fn a_clock_set_back_does_no_harm() {
    let mut f = Fixture::new();
    let id = f.save("The kiln fires at 1,240 degrees");
    f.clock.advance(-30 * DAY);
    assert_eq!(f.strength(id), 1.0);
    assert!(f.store.open(id, Some("a"), None).unwrap().counted);
}
