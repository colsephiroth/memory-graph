//! Questions about the graph as a whole, in a small part of Cypher that only
//! reads: "what depends on this, two links out", or "strong memories that
//! nobody has reviewed".
//!
//! It is written for Claude, which knows Cypher already. So what is supported is
//! what it is most likely to write, a mistake is answered with what to write
//! instead, and a query that would find nothing for a silly reason says so.

mod parse;
mod run;
mod value;

pub(crate) use run::run;

/// What a query found, ready to be shown.
#[derive(Debug, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// How many rows there were before the limit.
    pub found: usize,
    /// What may have been missed, and why.
    pub notes: Vec<String>,
}

/// A relation as both a link and a query may write it: `DEPENDS_ON` in one is
/// "depends on" in the other.
fn plain(relation: &str) -> String {
    let words = relation.split(|c: char| !c.is_alphanumeric());
    let words: Vec<String> = words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.join(" ")
}
