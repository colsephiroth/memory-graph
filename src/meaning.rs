//! Search by meaning, which finds a memory that uses other words than the search.
//!
//! A language model turns text into a vector, and texts that mean similar
//! things get similar vectors. This is optional: without a model, search goes
//! by words alone. The vectors have a file of their own beside the log. It can
//! be deleted at any time, since they can all be worked out again.

use crate::Result;
use crate::model::Memory;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Turns text into vectors.
pub trait Model: Send {
    /// Different for every model, because their vectors can't be compared.
    fn id(&self) -> u32;
    /// How many numbers are in each vector.
    fn size(&self) -> usize;
    /// A vector of length 1.
    fn vector(&self, text: &str) -> Result<Vec<f32>>;
}

const PREFIX: &str = "vectors-";

/// Stands for one text.
pub type Key = u64;

pub struct Meaning {
    pub model: Box<dyn Model>,
    path: PathBuf,
    vectors: HashMap<Key, Vec<f32>>,
    /// How much of the file has been read.
    end: u64,
}

impl Meaning {
    pub fn new(model: Box<dyn Model>, dir: &Path) -> Self {
        let path = dir.join(format!("{PREFIX}{:08x}", model.id()));
        Self {
            model,
            path,
            vectors: HashMap::new(),
            end: 0,
        }
    }

    pub fn has(&self, key: Key) -> bool {
        self.vectors.contains_key(&key)
    }

    /// From 1 for the same meaning to around 0 for nothing in common.
    pub fn closeness(&self, key: Key, query: &[f32]) -> Option<f64> {
        let vector = self.vectors.get(&key)?;
        let sum: f32 = vector.iter().zip(query).map(|(a, b)| a * b).sum();
        Some(f64::from(sum))
    }

    /// Reads what was added to the file since last time. The caller holds a lock.
    pub fn catch_up(&mut self) -> Result<()> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.vectors.clear();
                self.end = 0;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        if file.metadata()?.len() < self.end {
            self.vectors.clear();
            self.end = 0;
        }
        file.seek(SeekFrom::Start(self.end))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        for record in bytes.chunks_exact(self.record_size()) {
            // A damaged one is skipped, and so worked out again.
            if let Some((key, vector)) = decode(record) {
                self.vectors.insert(key, vector);
            }
            self.end += record.len() as u64;
        }
        Ok(())
    }

    /// Adds vectors to the file. The caller holds the exclusive lock and has caught up.
    pub fn add(&mut self, new: Vec<(Key, Vec<f32>)>) -> Result<()> {
        let bytes: Vec<u8> = new.iter().flat_map(|(key, v)| encode(*key, v)).collect();
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.path)?;
        // Whatever a write that was cut off left behind goes first.
        file.set_len(self.end)?;
        file.seek(SeekFrom::Start(self.end))?;
        file.write_all(&bytes)?;
        self.end += bytes.len() as u64;
        self.vectors.extend(new);
        Ok(())
    }

    /// Writes the file anew after it was erased, with only these vectors in it.
    pub fn keep_only(&mut self, live: impl Fn(Key) -> bool) -> Result<()> {
        let kept = self.vectors.drain().filter(|(key, _)| live(*key)).collect();
        self.end = 0;
        self.add(kept)
    }

    fn record_size(&self) -> usize {
        size_of::<Key>() + self.model.size() * size_of::<f32>() + size_of::<u32>()
    }
}

/// The part of a memory that is compared with searches.
pub fn text(memory: &Memory) -> String {
    let keywords = memory.keywords.join(", ");
    format!("{}. {keywords}\n{}", memory.summary, memory.body)
}

/// FNV-1a. Unlike the standard hasher, it gives the same answer in every version.
pub fn key(text: &str) -> Key {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Deletes the vectors of every model. A vector gives away some of its text, so
/// this is part of forgetting a memory.
pub fn erase(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(PREFIX) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// The key, the numbers, and a CRC-32 of both.
fn encode(key: Key, vector: &[f32]) -> Vec<u8> {
    let mut bytes = key.to_le_bytes().to_vec();
    bytes.extend(vector.iter().flat_map(|n| n.to_le_bytes()));
    let sum = crc32fast::hash(&bytes);
    bytes.extend(sum.to_le_bytes());
    bytes
}

fn decode(record: &[u8]) -> Option<(Key, Vec<f32>)> {
    let (rest, sum) = record.split_last_chunk::<4>()?;
    let (key, numbers) = rest.split_first_chunk::<8>()?;
    if u32::from_le_bytes(*sum) != crc32fast::hash(rest) {
        return None;
    }
    let numbers = numbers.as_chunks::<4>().0.iter();
    let vector = numbers.map(|n| f32::from_le_bytes(*n)).collect();
    Some((u64::from_le_bytes(*key), vector))
}
