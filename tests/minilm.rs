//! Checks the arithmetic against PyTorch.
//!
//! Make the folder with `python tests/minilm_reference.py FOLDER`, then run
//! `MINILM_REFERENCE=FOLDER cargo test --features meaning --test minilm -- --ignored`.

#![cfg(feature = "meaning")]

use memory_graph::Model;
use memory_graph::minilm::MiniLm;

#[test]
#[ignore = "needs a folder made by tests/minilm_reference.py"]
fn agrees_with_pytorch() {
    let folder = std::path::PathBuf::from(std::env::var("MINILM_REFERENCE").unwrap());
    let model = MiniLm::load(&folder).unwrap();
    let expected = std::fs::read(folder.join("expected.json")).unwrap();
    let expected: Vec<(String, Vec<f32>)> = serde_json::from_slice(&expected).unwrap();
    assert!(!expected.is_empty());
    for (text, wanted) in expected {
        let vector = model.vector(&text).unwrap();
        assert_eq!(vector.len(), wanted.len());
        let most = vector
            .iter()
            .zip(&wanted)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(most < 1e-5, "off by {most} for {text:.40}");
    }
}
