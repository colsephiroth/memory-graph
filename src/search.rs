//! Word search, ranked by BM25. Strength plays no part in it.

use crate::model::{Id, Memory};
use rust_stemmers::{Algorithm, Stemmer};
use std::collections::{HashMap, HashSet};

const STOPWORDS: &[&str] = &[
    "a", "about", "am", "an", "and", "any", "are", "as", "at", "be", "been", "but", "by", "can",
    "could", "did", "do", "does", "for", "from", "had", "has", "have", "he", "her", "his", "how",
    "i", "if", "in", "into", "is", "it", "its", "just", "me", "my", "no", "not", "of", "on", "or",
    "our", "out", "she", "should", "so", "some", "that", "the", "their", "them", "then", "there",
    "these", "they", "this", "to", "up", "us", "was", "we", "were", "what", "when", "where",
    "which", "who", "why", "will", "with", "would", "you", "your",
];

/// A match in the summary or keywords counts this many times one in the body.
const HEADLINE_WEIGHT: f64 = 3.0;

pub struct Index {
    stemmer: Stemmer,
    documents: HashMap<Id, Document>,
    /// In how many memories each word appears.
    spread: HashMap<String, usize>,
    total_length: f64,
}

struct Document {
    weights: HashMap<String, f64>,
    length: f64,
}

pub struct Match {
    pub id: Id,
    pub score: f64,
    /// How many different words of the query were found.
    pub words: usize,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            stemmer: Stemmer::create(Algorithm::English),
            documents: HashMap::new(),
            spread: HashMap::new(),
            total_length: 0.0,
        }
    }
}

impl Index {
    pub fn put(&mut self, memory: &Memory) {
        self.remove(memory.id);
        let mut weights: HashMap<String, f64> = HashMap::new();
        let headline = std::iter::once(&memory.summary).chain(&memory.keywords);
        for (text, weight) in headline
            .map(|text| (text, HEADLINE_WEIGHT))
            .chain(std::iter::once((&memory.body, 1.0)))
        {
            for word in self.words(text) {
                *weights.entry(word).or_default() += weight;
            }
        }
        for word in weights.keys() {
            *self.spread.entry(word.clone()).or_default() += 1;
        }
        let length = weights.values().sum();
        self.total_length += length;
        self.documents
            .insert(memory.id, Document { weights, length });
    }

    pub fn remove(&mut self, id: Id) {
        let Some(old) = self.documents.remove(&id) else {
            return;
        };
        self.total_length -= old.length;
        for word in old.weights.keys() {
            if let Some(count) = self.spread.get_mut(word) {
                *count -= 1;
            }
        }
    }

    /// Every memory with at least one of the words, best first.
    pub fn search(&self, query: &str) -> Vec<Match> {
        const K1: f64 = 1.2;
        const B: f64 = 0.75;
        let count = self.documents.len() as f64;
        let average = self.total_length / count.max(1.0);
        let words: HashSet<String> = self.words(query).collect();
        // Sorted, so that adding up the scores gives the same result every time.
        let mut words: Vec<(String, f64)> = words
            .into_iter()
            .filter_map(|word| {
                let spread = *self.spread.get(&word).filter(|n| **n > 0)? as f64;
                let rarity = (1.0 + (count - spread + 0.5) / (spread + 0.5)).ln();
                Some((word, rarity))
            })
            .collect();
        words.sort_by(|a, b| a.0.cmp(&b.0));

        let mut matches: Vec<Match> = self
            .documents
            .iter()
            .filter_map(|(id, document)| {
                let mut found = Match {
                    id: *id,
                    score: 0.0,
                    words: 0,
                };
                for (word, rarity) in &words {
                    if let Some(weight) = document.weights.get(word) {
                        let damping = K1 * (1.0 - B + B * document.length / average);
                        found.score += rarity * weight * (K1 + 1.0) / (weight + damping);
                        found.words += 1;
                    }
                }
                (found.words > 0).then_some(found)
            })
            .collect();
        matches.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.id.cmp(&a.id)));
        matches
    }

    fn words(&self, text: &str) -> impl Iterator<Item = String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .filter(|word| !STOPWORDS.contains(&word.as_str()))
            .map(|word| self.stemmer.stem(&word).into_owned())
    }
}
