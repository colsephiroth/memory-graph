#![allow(dead_code)] // Each test file uses a different part.

use memory_graph::strength::Policy;
use memory_graph::time::{DAY, ManualClock};
use memory_graph::{Id, NewMemory, Store, Tier};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A store in a folder of its own, with a clock the test moves.
pub struct Fixture {
    pub folder: TempDir,
    pub clock: ManualClock,
    pub store: Store,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_policy(Policy::default())
    }

    pub fn with_policy(policy: Policy) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(20_000 * DAY);
        let store = Store::with(folder.path(), Box::new(clock.clone()), policy).unwrap();
        Self {
            folder,
            clock,
            store,
        }
    }

    /// Another process with the same folder open.
    pub fn second_store(&self) -> Store {
        reopen(self.folder.path(), &self.clock)
    }

    pub fn log(&self) -> PathBuf {
        self.folder.path().join("memory.log")
    }

    pub fn save(&mut self, summary: &str) -> Id {
        self.store.save(fact(summary)).unwrap().id
    }

    pub fn tier(&mut self, id: Id) -> Tier {
        let (memories, _) = self.store.everything().unwrap();
        memories.into_iter().find(|(m, ..)| m.id == id).unwrap().1
    }

    pub fn strength(&mut self, id: Id) -> f64 {
        let (memories, _) = self.store.everything().unwrap();
        memories.into_iter().find(|(m, ..)| m.id == id).unwrap().2
    }
}

pub fn reopen(folder: &Path, clock: &ManualClock) -> Store {
    Store::with(folder, Box::new(clock.clone()), Policy::default()).unwrap()
}

pub fn fact(summary: &str) -> NewMemory {
    NewMemory {
        summary: summary.into(),
        body: format!("The full story of: {summary}"),
        source: "a test".into(),
        date: None,
        keywords: vec![],
        pinned: false,
    }
}
