//! A project's own graph, kept in its git repository.
//!
//! It is two text files that both belong in git: what is known, and how much it
//! is used. Losing the second costs only strength. Git merges them line by
//! line, so any mix of the lines from two branches has to be a good file and
//! mean the same whatever their order. [`facts`] and [`usage`] say how.
//!
//! The files are small and replaced whole on every write, so one is never half
//! written, and any program can read them at any time.

mod facts;
mod usage;

use crate::error::invalid;
use crate::log::{Lock, private, private_dir, write_whole};
use crate::model::{Action, Graph, Id, Label, code};
use crate::store::TOGETHER_WITHIN;
use crate::time::{DAY, Millis, date};
use crate::{Error, Result, meaning};
use facts::Facts;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use usage::Usage;

pub(crate) use usage::Added;

const FOLDER: &str = ".memory-graph";
const FACTS: &str = "memories.jsonl";
const USE: &str = "use.txt";
/// The lock and other things that only matter on this machine.
const LOCAL: &str = "local";

/// `merge=union` has git keep the lines of both sides, and the last one has
/// GitHub fold the file away in a pull request.
const ATTRIBUTES: &str = "\
memories.jsonl text eol=lf merge=union
use.txt text eol=lf merge=union linguist-generated
";

/// Opens stay on record by the day for this long, and a month at a time after.
const FOLD_AFTER: Millis = 90 * DAY;

const NAMES: &[u8] = code::LETTERS;

pub(crate) struct Project {
    dir: PathBuf,
    /// The files as they were last read or written.
    seen: Option<(String, String)>,
    facts: Facts,
    usage: Usage,
}

/// The nearest project graph at or above a folder, in the same repository.
pub fn find(from: &Path) -> Option<PathBuf> {
    for folder in from.ancestors() {
        let dir = folder.join(FOLDER);
        if Project::is_at(&dir) {
            return Some(dir);
        }
        if folder.join(".git").exists() {
            break;
        }
    }
    None
}

/// Where a new graph for the project around a folder goes: the top of its
/// repository. None if it isn't in one.
pub fn place_for(from: &Path) -> Option<PathBuf> {
    let mut above = from.ancestors();
    let top = above.find(|folder| folder.join(".git").exists())?;
    Some(top.join(FOLDER))
}

impl Project {
    pub fn is_at(dir: &Path) -> bool {
        dir.join(FACTS).is_file()
    }

    /// Makes an empty graph.
    pub fn make(dir: &Path) -> Result<()> {
        if Self::is_at(dir) || dir.join("memory.log").exists() {
            return invalid(format!("{} already holds memories", dir.display()));
        }
        fs::create_dir_all(dir)?;
        let project = Self::new(dir);
        let _lock = project.lock()?;
        project.replace(".gitattributes", ATTRIBUTES)?;
        project.replace(USE, &project.usage.write())?;
        // Last, because this is the file that makes it a graph.
        project.replace(FACTS, &project.facts.write())
    }

    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            seen: None,
            facts: Facts::default(),
            usage: Usage::default(),
        }
    }

    /// Where files that stay on this machine go.
    pub fn local(dir: &Path) -> PathBuf {
        dir.join(LOCAL)
    }

    /// Needed to write. Reading needs none, since files are replaced whole.
    pub fn lock(&self) -> Result<Lock> {
        let local = Self::local(&self.dir);
        if !local.join(".gitignore").exists() {
            private_dir(&local)?;
            fs::write(local.join(".gitignore"), "*\n")?;
        }
        let mut options = private();
        let options = options.read(true).write(true).create(true).truncate(false);
        let file = options.open(local.join("lock"))?;
        file.lock()?;
        Ok(Lock(file))
    }

    /// Reads the files again and gives the graph if they changed, which a
    /// checkout or a merge can do at any time. Changes nothing.
    pub fn refresh(&mut self) -> Result<Option<Graph>> {
        let facts = match read(&self.dir.join(FACTS))? {
            Some(text) => text,
            None => {
                return invalid(format!(
                    "{} is gone; this branch may not have a memory graph",
                    self.dir.join(FACTS).display()
                ));
            }
        };
        let usage = read(&self.dir.join(USE))?;
        let new = (facts, usage.unwrap_or_default());
        if self.seen.as_ref() == Some(&new) {
            return Ok(None);
        }
        // Git may be writing one of them right now, and what is missing would be
        // lost if it were written back like that.
        for (name, text, last) in [(FACTS, &new.0, "\"z\""), (USE, &new.1, "zz")] {
            let gone = name == USE && !self.dir.join(USE).exists();
            if !gone && !text.lines().any(|line| line == last) {
                return Err(Error::Damaged(format!(
                    "{name} is cut short, without its line {last}. Git may be writing it, so try \
                     again. If that doesn't help, git has the earlier versions"
                )));
            }
        }
        (self.facts, self.usage) = (Facts::read(&new.0)?, Usage::read(&new.1)?);
        self.seen = Some(new);
        Ok(Some(self.graph()))
    }

    fn graph(&self) -> Graph {
        let mut graph = self.facts.graph();
        self.usage.strengthen(&mut graph);
        graph
    }

    /// An id that nothing here has used.
    pub fn new_id(&self) -> Id {
        loop {
            let id = Id::in_project(crate::mcp::random());
            if !self.facts.knows(id) {
                return id;
            }
        }
    }

    /// Adds facts. The caller holds the lock and has refreshed.
    pub fn act(&mut self, actions: Vec<Action>, label: &Label, at: Millis) -> Result<Graph> {
        for action in actions {
            self.facts.act(action, label, at)?;
        }
        self.finish()
    }

    /// Notes an open, and says what that added. The caller holds the lock and
    /// has refreshed. A session goes by a name made from its own, which says
    /// nothing about it.
    pub fn open(
        &mut self,
        id: Id,
        session: Option<&str>,
        via: Option<Id>,
        now: Millis,
    ) -> Result<(Added, Option<Graph>)> {
        let session = session.map(tag);
        let goes_on = match &session {
            Some(session) => self.goes_on(session, now)?,
            None => false,
        };
        let added = self
            .usage
            .open(session.as_deref(), &date(now), id, via, goes_on);
        match added {
            Some(added) => Ok((added, Some(self.finish()?))),
            None => Ok((
                Added {
                    counted: false,
                    connected: vec![],
                },
                None,
            )),
        }
    }

    /// Whether a session opened something within the hour, noting that it does
    /// so now. The files give only the day, so this is kept on the machine. If
    /// it is lost, two opens go unconnected.
    fn goes_on(&self, session: &str, now: Millis) -> Result<bool> {
        let path = Self::local(&self.dir).join("recent");
        let text = read(&path)?.unwrap_or_default();
        let mut found = false;
        let mut new = String::new();
        for line in text.lines() {
            let Some((name, at)) = line.split_once(' ') else {
                continue;
            };
            let recent = at
                .parse()
                .is_ok_and(|at: Millis| (now - at).abs() <= TOGETHER_WITHIN);
            if recent && name == session {
                found = true;
            } else if recent {
                new.push_str(&format!("{line}\n"));
            }
        }
        new.push_str(&format!("{session} {now}\n"));
        fs::write(path, new)?;
        Ok(found)
    }

    pub fn forget(&mut self, id: Id) -> Result<Graph> {
        self.facts.forget(id)?;
        self.finish()
    }

    /// Folds old opens into totals, and writes both files the usual way, which
    /// also clears away what a merge left in them. Returns how many lines of
    /// opens were folded.
    pub fn tidy(&mut self, now: Millis) -> Result<(usize, Graph)> {
        let graph = self.facts.graph();
        let lines = self.usage.fold(now - FOLD_AFTER, &graph);
        Ok((lines, self.finish()?))
    }

    /// How many lines of opens are old enough to fold.
    pub fn foldable(&self, now: Millis) -> usize {
        self.usage.foldable(now - FOLD_AFTER)
    }

    pub fn bytes(&self) -> (usize, usize) {
        let seen = self.seen.as_ref();
        seen.map_or((0, 0), |(facts, usage)| (facts.len(), usage.len()))
    }

    /// Writes whichever file changed.
    fn finish(&mut self) -> Result<Graph> {
        let new = (self.facts.write(), self.usage.write());
        let old = self.seen.take().unwrap_or_default();
        if new.0 != old.0 {
            self.replace(FACTS, &new.0)?;
        }
        if new.1 != old.1 {
            self.replace(USE, &new.1)?;
        }
        self.seen = Some(new);
        Ok(self.graph())
    }

    fn replace(&self, name: &str, text: &str) -> Result<()> {
        // These go in git, so they get the same access as any file there.
        let partial = Self::local(&self.dir).join(format!("{name}.new"));
        write_whole(
            OpenOptions::new(),
            &partial,
            &self.dir.join(name),
            text.as_bytes(),
        )
    }
}

/// None if there is no such file.
fn read(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Error::Damaged(format!("{name} isn't plain text"))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A short name that always comes out the same for the same text.
fn tag(text: &str) -> String {
    code::write(meaning::key(text) % code::COUNT)
}

/// What git leaves in a file when it stops for a conflict. Both sides are
/// wanted, so there is nothing to decide, and the next write clears these away.
fn is_leftover(line: &str) -> bool {
    ["<<<<<<<", "|||||||", "=======", ">>>>>>>"]
        .iter()
        .any(|mark| line.starts_with(mark))
}

fn damaged(file: &str, line: usize, what: &str) -> Error {
    Error::Damaged(format!(
        "line {} of {file}: {what}. Git has the earlier versions",
        line + 1
    ))
}
