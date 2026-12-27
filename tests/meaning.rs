//! Search by meaning, with a stand-in model that knows three meanings.

mod common;

use common::{Fixture, fact};
use memory_graph::time::DAY;
use memory_graph::{Correction, Hit, Id, Model, Result, Store};

/// Knows that some words mean the same. Each number is one meaning.
struct Synonyms(u32);

impl Model for Synonyms {
    fn id(&self) -> u32 {
        self.0
    }

    fn size(&self) -> usize {
        4
    }

    fn vector(&self, text: &str) -> Result<Vec<f32>> {
        let text = text.to_lowercase();
        let groups = [
            &["kiln", "furnace"],
            &["glaze", "coating"],
            &["clay", "mud"],
        ];
        let mut vector: Vec<f32> = groups
            .iter()
            .map(|g| f32::from(u8::from(g.iter().any(|w| text.contains(w)))))
            .collect();
        vector.push(0.1);
        let length = vector.iter().map(|n| n * n).sum::<f32>().sqrt();
        Ok(vector.iter().map(|n| n / length).collect())
    }
}

fn ids(hits: &[Hit]) -> Vec<Id> {
    hits.iter().map(|h| h.id).collect()
}

fn vectors(f: &Fixture) -> std::path::PathBuf {
    f.folder.path().join("vectors-00000001")
}

fn with_model(store: &mut Store) {
    store.use_model(Box::new(Synonyms(1))).unwrap();
}

#[test]
fn finds_what_uses_other_words() {
    let mut f = Fixture::new();
    let kiln = f.save("The kiln is hot at noon");
    let glaze = f.save("The glaze is blue");
    assert!(f.store.scan("furnace", 10).unwrap().is_empty());
    with_model(&mut f.store);
    // Saved before there was a model, so found only once prepared.
    assert!(f.store.scan("furnace", 10).unwrap().is_empty());
    assert_eq!(f.store.fill_vectors(100).unwrap(), 2);
    assert_eq!(f.store.fill_vectors(100).unwrap(), 0);
    assert_eq!(ids(&f.store.scan("furnace", 10).unwrap()), [kiln]);
    // Saved with a model, and ready at once.
    let mud = f.save("The clay is red");
    assert_eq!(ids(&f.store.scan("mud", 10).unwrap()), [mud]);
    // Matching in both ways beats matching in one.
    let both = f.save("The furnace coating");
    assert_eq!(f.store.scan("furnace coating", 10).unwrap()[0].id, both);
    // A word nobody else understands still works, and nonsense finds nothing.
    assert_eq!(ids(&f.store.scan("blue", 10).unwrap()), [glaze]);
    assert!(f.store.scan("xylophone", 10).unwrap().is_empty());
}

#[test]
fn strength_still_plays_no_part_and_nothing_changes() {
    let mut f = Fixture::new();
    with_model(&mut f.store);
    let popular = f.save("The kiln with a glaze shelf");
    let right = f.save("The kiln");
    f.clock.advance(50 * DAY);
    for session in 0..20 {
        f.store
            .open(popular, Some(&session.to_string()), None)
            .unwrap();
    }
    let log = std::fs::read(f.log()).unwrap();
    let kept = std::fs::read(vectors(&f)).unwrap();
    assert_eq!(ids(&f.store.scan("furnace", 10).unwrap()), [right, popular]);
    assert_eq!(std::fs::read(f.log()).unwrap(), log);
    assert_eq!(std::fs::read(vectors(&f)).unwrap(), kept);
}

#[test]
fn the_vectors_can_be_lost_damaged_or_cut_off() {
    let mut f = Fixture::new();
    with_model(&mut f.store);
    let kiln = f.save("The kiln is hot");
    let glaze = f.save("The glaze is blue");
    let whole = std::fs::read(vectors(&f)).unwrap();

    let mut damaged = whole.clone();
    damaged[10] ^= 1;
    for (bytes, missing) in [
        (vec![], 2),
        (whole[..whole.len() - 3].to_vec(), 1),
        (damaged, 1),
    ] {
        std::fs::write(vectors(&f), bytes).unwrap();
        let mut store = f.second_store();
        with_model(&mut store);
        assert_eq!(store.fill_vectors(100).unwrap(), missing);
        assert_eq!(ids(&store.scan("furnace", 10).unwrap()), [kiln]);
        assert_eq!(ids(&store.scan("coating", 10).unwrap()), [glaze]);
        // And they lasted.
        let mut store = f.second_store();
        with_model(&mut store);
        assert_eq!(store.fill_vectors(100).unwrap(), 0);
    }
    std::fs::remove_file(vectors(&f)).unwrap();
    assert!(f.store.scan("furnace", 10).unwrap().is_empty());
    assert_eq!(f.store.fill_vectors(100).unwrap(), 2);
    assert_eq!(ids(&f.store.scan("furnace", 10).unwrap()), [kiln]);
}

#[test]
fn programs_with_and_without_the_model_share_a_folder() {
    let mut f = Fixture::new();
    let mut with = f.second_store();
    with_model(&mut with);
    let kiln = f.save("The kiln is hot");
    let glaze = with.save(fact("The glaze is blue")).unwrap().id;
    // The save by the one with a model caught up on the other's.
    assert_eq!(ids(&with.scan("furnace", 10).unwrap()), [kiln]);
    let change = Correction {
        reason: "It moved".into(),
        summary: Some("The clay".into()),
        body: Some("It is outside".into()),
        ..Default::default()
    };
    with.correct(kiln, change).unwrap();
    assert!(with.scan("furnace", 10).unwrap().is_empty());
    assert_eq!(ids(&with.scan("mud", 10).unwrap()), [kiln]);
    // Another model keeps to its own file.
    let mut other = f.second_store();
    other.use_model(Box::new(Synonyms(2))).unwrap();
    assert_eq!(other.fill_vectors(100).unwrap(), 2);
    assert_eq!(ids(&other.scan("coating", 10).unwrap()), [glaze]);
}

#[test]
fn forgetting_erases_the_vectors_too() {
    let mut f = Fixture::new();
    let mut with = f.second_store();
    with_model(&mut with);
    let secret = with.save(fact("The kiln is hot")).unwrap().id;
    let kept = with.save(fact("The glaze is blue")).unwrap().id;
    let size = std::fs::metadata(vectors(&f)).unwrap().len();
    with.forget(secret).unwrap();
    assert_eq!(std::fs::metadata(vectors(&f)).unwrap().len(), size / 2);
    assert_eq!(ids(&with.scan("coating", 10).unwrap()), [kept]);

    // Without the model the vectors can't be sorted out, so all of them go.
    f.store.forget(kept).unwrap();
    assert!(!vectors(&f).exists());
}
