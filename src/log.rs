//! The file everything is kept in: one line per write, only ever added to.
//!
//! Each line is a CRC-32, a space, and the JSON it covers. The first line is a
//! header and the rest are lists of events. A write is always a single line, so
//! it is either all there or not there at all. A write is reported as done only after it has been synced to disk,
//! so a sudden stop can only leave a half-written line at the very end. That
//! line was never reported as saved, and the next write clears it away into a
//! file of its own. Damage anywhere else is refused, never repaired quietly.

use crate::model::Event;
use crate::time::Millis;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const FORMAT: u32 = 1;
const LOG: &str = "memory.log";
const TORN: &str = "memory.log.torn";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    pub created: Millis,
    /// Goes up each time the file is rewritten, so other processes that have
    /// it loaded know to start over.
    pub generation: u64,
    /// Ids below this were used at some point, even if nothing here shows it.
    pub next_id: u64,
}

pub struct Log {
    dir: PathBuf,
}

/// The part of the file read by one call.
pub struct Tail {
    pub header: Header,
    pub events: Vec<Event>,
    /// True when the caller's position was stale and `events` is everything.
    pub from_start: bool,
    /// Where the last whole line ends.
    pub end: u64,
    /// A half-written line follows `end`.
    pub torn: bool,
}

/// Released when dropped.
pub struct Lock(#[allow(dead_code)] pub(crate) File);

impl Log {
    /// Makes the folder and an empty log if there isn't one yet.
    pub fn open(dir: &Path, now: Millis) -> Result<Self> {
        let log = Self {
            dir: dir.to_path_buf(),
        };
        private_dir(dir)?;
        let _lock = log.lock_exclusive()?;
        // The header goes in by rename, so the file never exists without one.
        if !log.path().try_exists()? {
            let header = Header {
                format: FORMAT,
                created: now,
                generation: 1,
                next_id: 1,
            };
            log.replace(&encode(&header)?)?;
        }
        Ok(log)
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(LOG)
    }

    pub fn lock_shared(&self) -> Result<Lock> {
        let file = self.lock_file()?;
        file.lock_shared()?;
        Ok(Lock(file))
    }

    pub fn lock_exclusive(&self) -> Result<Lock> {
        let file = self.lock_file()?;
        file.lock()?;
        Ok(Lock(file))
    }

    /// A separate file, because the log itself can be replaced.
    fn lock_file(&self) -> Result<File> {
        Ok(private()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join("lock"))?)
    }

    /// Reads what was added after `position`, which is the generation and end
    /// of the last read. Changes nothing. The caller holds a lock.
    pub fn read(&self, position: Option<(u64, u64)>) -> Result<Tail> {
        let mut file = File::open(self.path())?;
        let length = file.metadata()?.len();
        let (header, header_end) = read_header(&mut file)?;
        let known = position
            .filter(|(generation, end)| *generation == header.generation && *end <= length)
            .map(|(_, end)| end);
        let start = known.unwrap_or(header_end);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let (events, used) = decode_lines(&bytes, start)?;
        Ok(Tail {
            header,
            events,
            from_start: known.is_none(),
            end: start + used as u64,
            torn: used < bytes.len(),
        })
    }

    /// Adds events after `end` and returns the new end once they are on disk.
    /// The caller holds the exclusive lock and has read up to `end`.
    pub fn append(&self, end: u64, events: &[Event]) -> Result<u64> {
        let bytes = encode(&events)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path())?;
        self.set_torn_aside(&mut file, end)?;
        file.seek(SeekFrom::Start(end))?;
        if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            // Take back a write that failed, such as on a full disk. If this
            // fails too, the next write finds a half line and clears it.
            let _ = file.set_len(end).and_then(|()| file.sync_all());
            return Err(e.into());
        }
        Ok(end + bytes.len() as u64)
    }

    fn set_torn_aside(&self, file: &mut File, end: u64) -> Result<()> {
        if file.metadata()?.len() <= end {
            return Ok(());
        }
        file.seek(SeekFrom::Start(end))?;
        let mut torn = Vec::new();
        file.read_to_end(&mut torn)?;
        let mut aside = private()
            .append(true)
            .create(true)
            .open(self.dir.join(TORN))?;
        aside.write_all(&torn)?;
        aside.write_all(b"\n")?;
        aside.sync_all()?;
        file.set_len(end)?;
        file.sync_all()?;
        Ok(())
    }

    /// Replaces the whole log in one step: either the old or the new file is
    /// there afterwards, never a mix. Anything set aside earlier goes too.
    pub fn rewrite(&self, header: &Header, events: &[Event]) -> Result<u64> {
        let mut bytes = encode(header)?;
        for event in events {
            bytes.extend(encode(&[event])?);
        }
        self.replace(&bytes)?;
        match fs::remove_file(self.dir.join(TORN)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        Ok(bytes.len() as u64)
    }

    fn replace(&self, bytes: &[u8]) -> Result<()> {
        write_whole(
            private(),
            &self.dir.join("memory.log.new"),
            &self.path(),
            bytes,
        )
    }

    /// Copies the log to a new file. The caller holds a lock and has read up to `end`.
    pub fn copy_to(&self, target: &Path, end: u64) -> Result<()> {
        if target.try_exists()? {
            return crate::error::invalid(format!("{} already exists", target.display()));
        }
        let mut bytes = Vec::new();
        File::open(self.path())?.take(end).read_to_end(&mut bytes)?;
        let mut partial = target.as_os_str().to_owned();
        partial.push(".partial");
        write_whole(private(), Path::new(&partial), target, &bytes)
    }

    /// Starts a log from a copy, after checking every line of it.
    pub fn restore(copy: &Path, dir: &Path) -> Result<()> {
        let bytes = fs::read(copy)?;
        let header_end = read_header(&mut bytes.as_slice())?.1;
        let (_, used) = decode_lines(&bytes[header_end as usize..], header_end)?;
        if header_end as usize + used < bytes.len() {
            return Err(Error::Damaged(format!("{} is cut short", copy.display())));
        }
        let log = Self {
            dir: dir.to_path_buf(),
        };
        private_dir(dir)?;
        let _lock = log.lock_exclusive()?;
        if log.path().try_exists()? {
            return crate::error::invalid(format!(
                "{} already holds memories; restore into an empty folder",
                dir.display()
            ));
        }
        log.replace(&bytes)
    }
}

/// Writes to `partial`, syncs it, then renames it to `target`.
pub(crate) fn write_whole(
    mut options: OpenOptions,
    partial: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<()> {
    let mut file = options
        .write(true)
        .create(true)
        .truncate(true)
        .open(partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(partial, target)?;
    // The rename itself has to reach the disk too. Windows has no way to do
    // this for a folder.
    #[cfg(unix)]
    {
        let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
        File::open(parent.unwrap_or(Path::new(".")))?.sync_all()?;
    }
    Ok(())
}

/// Memories are private, so only their owner can read the files.
pub(crate) fn private() -> OpenOptions {
    #[allow(unused_mut)]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

pub(crate) fn private_dir(dir: &Path) -> Result<()> {
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.recursive(true).create(dir)?)
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let json = serde_json::to_string(value).map_err(std::io::Error::from)?;
    Ok(format!("{:08x} {json}\n", crc32fast::hash(json.as_bytes())).into_bytes())
}

/// The JSON of a line without its newline, if the line is whole and undamaged.
fn checked(line: &[u8]) -> Option<&[u8]> {
    let (sum, json) = line.split_at_checked(9)?;
    let sum = std::str::from_utf8(sum).ok()?.strip_suffix(' ')?;
    (u32::from_str_radix(sum, 16).ok()? == crc32fast::hash(json)).then_some(json)
}

fn parse<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T> {
    serde_json::from_slice(json)
        .map_err(|e| Error::Damaged(format!("a line is whole but makes no sense here: {e}")))
}

fn read_header(file: &mut impl Read) -> Result<(Header, u64)> {
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < 1024 && file.read(&mut byte)? == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    let json = checked(&line)
        .ok_or_else(|| Error::Damaged("the first line is not a memory-graph header".into()))?;
    let header: Header = parse(json)?;
    if header.format != FORMAT {
        return Err(Error::Damaged(format!(
            "it uses format {}, and this version reads format {FORMAT}",
            header.format
        )));
    }
    Ok((header, line.len() as u64 + 1))
}

/// Decodes whole lines and says how many bytes they took. Stops at a bad line
/// if nothing good follows it, which is what a cut-off write looks like.
fn decode_lines(bytes: &[u8], offset: u64) -> Result<(Vec<Event>, usize)> {
    let mut events = Vec::new();
    let mut used = 0;
    let mut bad = false;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        match line.strip_suffix(b"\n").and_then(checked) {
            Some(_) if bad => {
                return Err(Error::Damaged(format!(
                    "the line at byte {} can't be read but later ones can",
                    offset + used as u64
                )));
            }
            Some(json) => {
                events.extend(parse::<Vec<Event>>(json)?);
                used += line.len();
            }
            None => bad = true,
        }
    }
    Ok((events, used))
}
