//! The memory store: everything Claude and the command line can do.

use crate::error::invalid;
use crate::log::{Header, Lock, Log};
use crate::meaning::{self, Key, Meaning};
use crate::model::{Action, Event, Graph, Id, Label, Link, LinkKey, Memory, TOGETHER, Tally, Use};
use crate::project::{Added, Project};
use crate::search::{Index, Match};
use crate::strength::Policy;
use crate::time::{Clock, HOUR, Millis, SystemClock, date, is_date};
use crate::{Error, Model, Result, Table, query};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const SUMMARY_LIMIT: usize = 200;
pub const BODY_LIMIT: usize = 20_000;
pub(crate) const SHORT_LIMIT: usize = 300;
const KEYWORD_LIMIT: usize = 20;

/// Without a session to go by, opens this close together count once.
const UNNAMED_GAP: Millis = 4 * HOUR;

/// A memory is connected to the last few others opened before it in the same
/// session, if they were opened recently. Connecting it to all of them would
/// tie everything in a long session to everything else.
pub(crate) const TOGETHER_MOST: usize = 3;
pub(crate) const TOGETHER_WITHIN: Millis = HOUR;

/// Memories opened together in one session may be a coincidence. A scan follows
/// such a link only once this many sessions have borne it out.
const TOGETHER_SESSIONS: usize = 2;

/// How many of the best matches bring their linked memories along, how many
/// each may bring, and how relevant those are next to the match itself.
const SPREAD_FROM: usize = 5;
const SPREAD_TO: usize = 5;
const SPREAD_SHARE: f64 = 0.5;

/// How close in meaning a memory has to be to a search to turn up for that alone.
const CLOSE_ENOUGH: f64 = 0.3;

/// After a write, this many memories that have no vector yet get one. That is
/// the new memory and any that were saved by a program without the model.
const VECTORS_PER_WRITE: usize = 10;

/// A memory shown beside a prompt nobody searched with has to share at least
/// this many words with it.
const PROMPT_WORDS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Hot,
    Warm,
    Cold,
}

/// A memory with its tier and strength at the time of asking.
pub type Weighed = (Memory, Tier, f64);

/// A link with its strength at the time of asking.
pub type WeighedLink = (Link, f64);

pub struct NewMemory {
    pub summary: String,
    pub body: String,
    pub source: String,
    /// Today, in UTC, if not given.
    pub date: Option<String>,
    pub keywords: Vec<String>,
    pub pinned: bool,
}

#[derive(Default)]
pub struct Correction {
    pub reason: String,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub source: Option<String>,
    pub date: Option<String>,
    pub keywords: Option<Vec<String>>,
    pub pinned: Option<bool>,
}

/// One line of a scan.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: Id,
    pub summary: String,
    pub date: String,
    pub tier: Tier,
    pub pinned: bool,
    /// Corrected on two branches, and nobody has said yet which holds.
    pub unsettled: bool,
    /// Set when it matched only through a link.
    pub via: Option<Via>,
}

/// `from` and `relation` read as in the link itself: `from relation to`.
#[derive(Clone, Debug, PartialEq)]
pub struct Via {
    pub from: Id,
    pub relation: String,
    pub to: Id,
}

#[derive(Debug, PartialEq)]
pub struct Neighbour {
    pub link: Via,
    /// Who stated the link. None if it came from being opened together.
    pub linked_by: Option<Label>,
    pub hit: Hit,
}

#[derive(Debug)]
pub struct Opened {
    pub memory: Memory,
    pub tier: Tier,
    pub strength_before: f64,
    pub strength: f64,
    /// False when this session had already opened it.
    pub counted: bool,
    /// The memories whose connection to this one grew stronger, or was made.
    pub connected: Vec<Id>,
    pub neighbours: Vec<Neighbour>,
}

#[derive(Debug)]
pub struct Saved {
    pub id: Id,
    /// Memories that may already say this.
    pub similar: Vec<Hit>,
}

pub struct Start {
    /// Pinned first, then strongest first.
    pub hot: Vec<Hit>,
    pub warm: usize,
    pub cold: usize,
    /// It is a project's graph, and so shared through git.
    pub is_project: bool,
}

#[derive(Debug, PartialEq)]
pub struct Stats {
    pub hot: usize,
    pub warm: usize,
    pub cold: usize,
    /// Links Claude stated.
    pub links: usize,
    /// Links made because two memories were opened together.
    pub together: usize,
    pub bytes: u64,
    /// A write was cut off at the end of the file. It was never reported as saved.
    pub torn: bool,
    /// Set for a project's graph.
    pub project: Option<ProjectStats>,
}

#[derive(Debug, PartialEq)]
pub struct ProjectStats {
    /// How much of `bytes` is about use.
    pub use_bytes: u64,
    /// Lines of opens that `tidy` would fold.
    pub foldable: usize,
    /// Memories corrected on two branches, with nobody having settled it.
    pub unsettled: Vec<Id>,
}

/// What `tidy` did.
#[derive(Debug, PartialEq)]
pub struct Tidied {
    pub folded: usize,
    pub bytes_before: u64,
    pub bytes: u64,
}

impl Stats {
    pub fn total(&self) -> usize {
        self.hot + self.warm + self.cold
    }
}

pub struct Backup {
    pub memories: usize,
    pub path: PathBuf,
}

/// Where the memories are kept.
enum Files {
    /// One file that is only ever added to, for one person.
    Log(Log),
    /// Two files in a project's repository, for git to merge.
    Project(Box<Project>),
}

pub struct Store {
    files: Files,
    clock: Box<dyn Clock>,
    policy: Policy,
    /// Goes on whatever is written. Set only by `labelled`.
    label: Label,
    graph: Graph,
    index: Index,
    /// Set when there is a model to search by meaning with.
    meaning: Option<Meaning>,
    /// The text that stands for each memory in a search by meaning.
    keys: HashMap<Id, Key>,
    /// For files that are only useful on this machine.
    dir: PathBuf,
    header: Option<Header>,
    end: u64,
    torn: bool,
}

impl Store {
    /// Makes an empty graph for a project, in a folder of its own.
    pub fn make_project(dir: &Path) -> Result<()> {
        Project::make(dir)
    }

    /// Opens the memories in a folder, making it if needed. If the folder holds
    /// a project's graph, it opens that.
    pub fn open_dir(dir: &Path) -> Result<Self> {
        Self::with(dir, Box::new(SystemClock), Policy::default())
    }

    pub fn with(dir: &Path, clock: Box<dyn Clock>, policy: Policy) -> Result<Self> {
        let (files, dir) = if Project::is_at(dir) {
            (
                Files::Project(Box::new(Project::new(dir))),
                Project::local(dir),
            )
        } else {
            (Files::Log(Log::open(dir, clock.now())?), dir.to_path_buf())
        };
        let mut store = Self {
            files,
            clock,
            policy,
            label: Label::default(),
            graph: Graph::default(),
            index: Index::default(),
            meaning: None,
            keys: HashMap::new(),
            dir,
            header: None,
            end: 0,
            torn: false,
        };
        store.read(|_| ())?;
        Ok(store)
    }

    /// Searches by meaning as well as by words from here on. Memories without
    /// a vector yet are found by words only, until `fill_vectors` gives them one.
    pub fn use_model(&mut self, model: Box<dyn Model>) -> Result<()> {
        self.meaning = Some(Meaning::new(model, &self.dir));
        self.read(|_| ())
    }

    /// Works out up to `most` missing vectors and returns how many it did.
    pub fn fill_vectors(&mut self, most: usize) -> Result<usize> {
        self.read(|_| ())?;
        let Some(meaning) = &self.meaning else {
            return Ok(0);
        };
        // The slow part is done without holding up other programs.
        let missing = self.keys.iter().filter(|(_, key)| !meaning.has(**key));
        let new = missing
            .take(most)
            .map(|(id, key)| {
                let text = meaning::text(&self.graph.memories[id]);
                Ok((*key, meaning.model.vector(&text)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let count = new.len();
        if count > 0 {
            let _lock = self.lock()?;
            self.catch_up()?;
            if let Some(meaning) = &mut self.meaning {
                meaning.add(new)?;
            }
        }
        Ok(count)
    }

    // Reading. None of these change anything.

    /// The best matches as one-line summaries.
    pub fn scan(&mut self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let vector = match &self.meaning {
            Some(meaning) if !query.trim().is_empty() => Some(meaning.model.vector(query)?),
            _ => None,
        };
        self.read(|s| {
            let mut matches = s.index.search(query);
            if let Some(vector) = vector {
                matches = blend(matches, s.close_to(&vector));
            }
            s.with_linked(&matches, limit)
        })
    }

    /// Answers a question in a small part of Cypher. Nothing it finds gets
    /// stronger, just as with a scan.
    pub fn query(&mut self, text: &str) -> Result<Table> {
        self.read(|s| {
            let tiers = s.tiers();
            let memories = s.graph.memories.values();
            let memories = memories.map(|m| (m, tiers[&m.id], s.strength(&m.uses)));
            let links = s.graph.links.values();
            let links = links.map(|l| (l, s.strength(&l.uses)));
            query::run(text, memories.collect(), links.collect(), s.clock.now())
        })?
    }

    /// Warm memories that a prompt calls to mind. Hot ones are in the session
    /// already, and cold ones wait to be searched for.
    pub fn recall(&mut self, prompt: &str, limit: usize) -> Result<Vec<Hit>> {
        self.read(|s| {
            let tiers = s.tiers();
            s.index
                .search(prompt)
                .into_iter()
                .filter(|m| m.words >= PROMPT_WORDS && tiers[&m.id] == Tier::Warm)
                .take(limit)
                .map(|m| s.hit(m.id, &tiers, None))
                .collect()
        })
    }

    /// What a new session should know from the beginning.
    pub fn start(&mut self) -> Result<Start> {
        self.read(|s| {
            let tiers = s.tiers();
            let hot = s
                .by_prominence()
                .into_iter()
                .filter(|id| tiers[id] == Tier::Hot);
            Start {
                hot: hot.map(|id| s.hit(id, &tiers, None)).collect(),
                warm: tiers.values().filter(|t| **t == Tier::Warm).count(),
                cold: tiers.values().filter(|t| **t == Tier::Cold).count(),
                is_project: s.is_project(),
            }
        })
    }

    pub fn stats(&mut self) -> Result<Stats> {
        self.read(|s| {
            let tiers = s.tiers();
            let count = |tier| tiers.values().filter(|t| **t == tier).count();
            let project = match &s.files {
                Files::Log(_) => None,
                Files::Project(project) => {
                    let memories = s.graph.memories.values();
                    let unsettled = memories.filter(|m| !m.apart.is_empty());
                    Some(ProjectStats {
                        use_bytes: project.bytes().1 as u64,
                        foldable: project.foldable(s.clock.now()),
                        unsettled: unsettled.map(|m| m.id).collect(),
                    })
                }
            };
            Stats {
                hot: count(Tier::Hot),
                warm: count(Tier::Warm),
                cold: count(Tier::Cold),
                links: s.graph.links.values().filter(|l| l.is_stated()).count(),
                together: s.graph.links.values().filter(|l| !l.is_stated()).count(),
                bytes: s.bytes(),
                torn: s.torn,
                project,
            }
        })
    }

    /// Every memory with its tier and strength, and every link, for export.
    pub fn everything(&mut self) -> Result<(Vec<Weighed>, Vec<WeighedLink>)> {
        self.read(|s| {
            let tiers = s.tiers();
            let memories = s.graph.memories.values();
            let memories = memories.map(|m| (m.clone(), tiers[&m.id], s.strength(&m.uses)));
            let links = s.graph.links.values();
            let links = links.map(|l| (l.clone(), s.strength(&l.uses)));
            (memories.collect(), links.collect())
        })
    }

    /// Who has used this and what they did, the latest first.
    pub fn callers(&mut self) -> Result<Vec<(Label, Tally)>> {
        self.read(|s| {
            let callers = s.graph.callers.iter();
            let mut callers: Vec<_> = callers.map(|(l, t)| (l.clone(), t.clone())).collect();
            callers.sort_by_key(|(_, tally)| std::cmp::Reverse(tally.last));
            callers
        })
    }

    /// Copies everything to a new file, which `restore` can start from.
    pub fn backup(&mut self, path: &Path) -> Result<Backup> {
        self.read(|s| {
            s.personal_only()?;
            let Files::Log(log) = &s.files else {
                unreachable!("asked just before");
            };
            log.copy_to(path, s.end)?;
            Ok(Backup {
                memories: s.graph.memories.len(),
                path: path.to_path_buf(),
            })
        })?
    }

    /// Makes today's backup in a folder, unless it is there already, and deletes
    /// all but the newest `keep` that this made.
    pub fn backup_daily(&mut self, folder: &Path, keep: usize) -> Result<Backup> {
        self.personal_only()?;
        std::fs::create_dir_all(folder)?;
        let today = folder.join(format!("memory-{}.log", date(self.clock.now())));
        let backup = if today.try_exists()? {
            Backup {
                memories: self.stats()?.total(),
                path: today,
            }
        } else {
            self.backup(&today)?
        };
        let mut made = Vec::new();
        for entry in std::fs::read_dir(folder)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let day = name
                .strip_prefix("memory-")
                .and_then(|n| n.strip_suffix(".log"));
            if day.is_some_and(is_date) {
                made.push(name);
            }
        }
        made.sort_unstable();
        for old in made.iter().rev().skip(keep.max(1)) {
            std::fs::remove_file(folder.join(old))?;
        }
        Ok(backup)
    }

    /// Fills an empty folder from a backup.
    pub fn restore(backup: &Path, dir: &Path) -> Result<Self> {
        if Project::is_at(dir) {
            return invalid("this is a project's graph; restore into an empty folder");
        }
        Log::restore(backup, dir)?;
        Self::open_dir(dir)
    }

    // Writing.

    /// Does something with a label on everything it writes.
    pub fn labelled<T>(&mut self, label: Label, act: impl FnOnce(&mut Self) -> T) -> T {
        self.label = label;
        let result = act(self);
        self.label = Label::default();
        result
    }

    /// Returns the full memory and strengthens it, along with its connections
    /// to the memories opened just before it in this session, and to `via` if
    /// the two are linked. A session strengthens each of them once.
    pub fn open(&mut self, id: Id, session: Option<&str>, via: Option<Id>) -> Result<Opened> {
        let session = session.map(str::trim).filter(|s| !s.is_empty());
        if let Some(session) = session {
            short("session", session)?;
        }
        if self.is_project() {
            return self.open_in_project(id, session, via);
        }
        self.write(|s| {
            let now = s.clock.now();
            let memory = s.memory(id)?;
            let strength_before = s.strength(&memory.uses);
            let owned = || session.map(str::to_owned);
            let mut actions = Vec::new();

            // The first use is the save, which is no reason to skip an open.
            let counted = is_new_use(&memory.uses[1..], session, now);
            if counted {
                actions.push(Action::Open {
                    id,
                    session: owned(),
                });
            }
            let mut connected = s.opened_just_before(id, session, now);
            let is_linked = |other| s.graph.links_of(id).any(|l| l.other(id) == other);
            connected.extend(via.filter(|v| !connected.contains(v) && is_linked(*v)));
            connected.retain(|other| {
                let mut links = s.graph.links_of(id).filter(|l| l.other(id) == *other);
                let action = if !is_linked(*other) {
                    let LinkKey { from, to, relation } = LinkKey::together(id, *other);
                    Action::Link {
                        from,
                        to,
                        relation,
                        session: owned(),
                    }
                } else if links.any(|l| is_new_use(l.times_used(), session, now)) {
                    Action::Follow {
                        from: *other,
                        to: id,
                        session: owned(),
                    }
                } else {
                    return false;
                };
                actions.push(action);
                true
            });
            Ok((actions, (strength_before, counted, connected)))
        })
        .map(|(before, counted, connected)| self.opened(id, before, counted, connected))
    }

    fn open_in_project(
        &mut self,
        id: Id,
        session: Option<&str>,
        via: Option<Id>,
    ) -> Result<Opened> {
        let _lock = self.lock()?;
        self.catch_up()?;
        let before = self.strength(&self.memory(id)?.uses);
        let is_linked = |v: &Id| self.graph.links_of(id).any(|l| l.other(id) == *v);
        let via = via.filter(is_linked);
        let now = self.clock.now();
        let Files::Project(project) = &mut self.files else {
            unreachable!("asked just before");
        };
        let (Added { counted, connected }, graph) = project.open(id, session, via, now)?;
        if let Some(graph) = graph {
            self.replace_graph(graph);
        }
        Ok(self.opened(id, before, counted, connected))
    }

    fn opened(&self, id: Id, before: f64, counted: bool, connected: Vec<Id>) -> Opened {
        let tiers = self.tiers();
        let memory = self.graph.memories[&id].clone();
        Opened {
            tier: tiers[&id],
            strength_before: before,
            strength: self.strength(&memory.uses),
            counted,
            connected,
            neighbours: self.neighbours(id, &tiers),
            memory,
        }
    }

    pub fn save(&mut self, new: NewMemory) -> Result<Saved> {
        let summary = summary(&new.summary)?;
        let body = body(&new.body)?;
        let source = short("source", &new.source)?;
        let given_date = new.date.as_deref().map(valid_date).transpose()?;
        let keywords = keywords(&new.keywords)?;
        let saved = self.write(|s| {
            if let Some(same) = s.graph.memories.values().find(|m| m.summary == summary) {
                return invalid(format!(
                    "{} already has this summary; correct that one instead of saving it twice",
                    same.id
                ));
            }
            let matches = s.index.search(&summary);
            let tiers = s.tiers();
            let similar = matches.iter().filter(|m| m.words >= PROMPT_WORDS).take(3);
            let similar = similar.map(|m| s.hit(m.id, &tiers, None)).collect();
            let id = s.new_id();
            let action = Action::Save {
                id,
                summary,
                body,
                source,
                date: given_date.unwrap_or_else(|| date(s.clock.now())),
                keywords,
                pinned: new.pinned,
            };
            Ok((vec![action], Saved { id, similar }))
        })?;
        self.fill_after_write();
        Ok(saved)
    }

    /// Links read as a sentence: `from relation to`.
    pub fn link(&mut self, from: Id, relation: &str, to: Id) -> Result<()> {
        let relation = relation_text(relation)?;
        if from == to {
            return invalid("a memory can't be linked to itself");
        }
        if relation == TOGETHER {
            return invalid("say how the two relate; being opened together is noted by itself");
        }
        self.write(|s| {
            s.memory(from)?;
            s.memory(to)?;
            let key = LinkKey {
                from,
                to,
                relation: relation.clone(),
            };
            if s.graph.links.contains_key(&key) {
                return invalid(format!("{from} {relation} {to} is already linked"));
            }
            Ok((
                vec![Action::Link {
                    from,
                    to,
                    relation,
                    session: None,
                }],
                (),
            ))
        })
    }

    pub fn unlink(&mut self, from: Id, relation: &str, to: Id) -> Result<()> {
        let relation = relation_text(relation)?;
        if relation == TOGETHER && self.is_project() {
            return invalid("that link comes from being opened together, and fades by itself");
        }
        self.write(|s| {
            let key = LinkKey {
                from,
                to,
                relation: relation.clone(),
            };
            if !s.graph.links.contains_key(&key) {
                return invalid(format!("there is no link {from} {relation} {to}"));
            }
            Ok((vec![Action::Unlink { from, to, relation }], ()))
        })
    }

    /// Changes what a memory says and keeps the earlier version in its history.
    /// This doesn't strengthen it. Returns what it is linked to, since those
    /// memories may rest on what just changed.
    pub fn correct(&mut self, id: Id, change: Correction) -> Result<Vec<Neighbour>> {
        let action = Action::Correct {
            id,
            reason: short("reason", &change.reason)?,
            summary: change.summary.as_deref().map(summary).transpose()?,
            body: change.body.as_deref().map(body).transpose()?,
            source: change
                .source
                .as_deref()
                .map(|s| short("source", s))
                .transpose()?,
            date: change.date.as_deref().map(valid_date).transpose()?,
            keywords: change.keywords.as_deref().map(keywords).transpose()?,
            pinned: change.pinned,
            reviewed: false,
        };
        if matches!(
            &action,
            Action::Correct {
                summary: None,
                body: None,
                source: None,
                date: None,
                keywords: None,
                pinned: None,
                ..
            }
        ) {
            return invalid("say what to change: summary, body, source, date, keywords or pinned");
        }
        let linked = self.write(|s| {
            s.memory(id)?;
            let mut linked = s.neighbours(id, &s.tiers());
            linked.retain(|n| n.link.relation != TOGETHER);
            Ok((vec![action], linked))
        })?;
        self.fill_after_write();
        Ok(linked)
    }

    /// Notes that a memory was checked and still holds. This changes neither
    /// what it says nor how strong it is.
    pub fn review(&mut self, id: Id, how: &str) -> Result<()> {
        let action = Action::Correct {
            id,
            reason: short("how it was checked", how)?,
            summary: None,
            body: None,
            source: None,
            date: None,
            keywords: None,
            pinned: None,
            reviewed: true,
        };
        self.write(|s| {
            s.memory(id)?;
            Ok((vec![action], ()))
        })
    }

    /// Erases a memory, its history and its links from the file. This can't be
    /// undone, and backups made earlier still have it. So does git, if this is
    /// a project's graph.
    pub fn forget(&mut self, id: Id) -> Result<()> {
        let _lock = self.lock()?;
        self.catch_up()?;
        self.memory(id)?;
        match &mut self.files {
            Files::Log(log) => {
                let all = log.read(None)?;
                let header = Header {
                    generation: all.header.generation + 1,
                    next_id: self.graph.next_id,
                    ..all.header
                };
                let kept: Vec<Event> = all
                    .events
                    .into_iter()
                    .filter(|e| !e.action.mentions(id))
                    .collect();
                log.rewrite(&header, &kept)?;
            }
            Files::Project(project) => {
                let graph = project.forget(id)?;
                self.replace_graph(graph);
            }
        }
        meaning::erase(&self.dir)?;
        if let Some(meaning) = &mut self.meaning {
            self.keys.remove(&id);
            let live: HashSet<Key> = self.keys.values().copied().collect();
            meaning.keep_only(|key| live.contains(&key))?;
        }
        self.catch_up()
    }

    /// Folds a project's old opens into monthly totals. Strength barely changes.
    pub fn tidy(&mut self) -> Result<Tidied> {
        let _lock = self.lock()?;
        self.catch_up()?;
        let bytes_before = self.bytes();
        let now = self.clock.now();
        let Files::Project(project) = &mut self.files else {
            return invalid("only a project's graph needs this");
        };
        let (folded, graph) = project.tidy(now)?;
        self.replace_graph(graph);
        Ok(Tidied {
            folded,
            bytes_before,
            bytes: self.bytes(),
        })
    }

    /// The write itself is done by now. If this goes wrong the memory is still
    /// there and found by its words, so it isn't reported as a failure.
    fn fill_after_write(&mut self) {
        let _ = self.fill_vectors(VECTORS_PER_WRITE);
    }

    // Keeping up with the file, which other processes may write to as well.

    fn read<T>(&mut self, look: impl FnOnce(&Self) -> T) -> Result<T> {
        let _lock = match &self.files {
            Files::Log(log) => Some(log.lock_shared()?),
            Files::Project(_) => None,
        };
        self.catch_up()?;
        Ok(look(self))
    }

    /// Keeps every other program from writing.
    fn lock(&self) -> Result<Lock> {
        match &self.files {
            Files::Log(log) => log.lock_exclusive(),
            Files::Project(project) => project.lock(),
        }
    }

    /// `plan` checks the request and says what to log. Nothing is logged if it fails.
    fn write<T>(&mut self, plan: impl FnOnce(&Self) -> Result<(Vec<Action>, T)>) -> Result<T> {
        let _lock = self.lock()?;
        self.catch_up()?;
        let (actions, answer) = plan(self)?;
        if actions.is_empty() {
            return Ok(answer);
        }
        let at = self.clock.now();
        let log = match &mut self.files {
            Files::Log(log) => log,
            Files::Project(project) => {
                let graph = project.act(actions, &self.label, at)?;
                self.replace_graph(graph);
                return Ok(answer);
            }
        };
        let events: Vec<Event> = actions
            .into_iter()
            .map(|action| Event {
                at,
                label: self.label.clone(),
                action,
            })
            .collect();
        self.end = log.append(self.end, &events)?;
        self.torn = false;
        self.apply(events);
        Ok(answer)
    }

    fn catch_up(&mut self) -> Result<()> {
        match &mut self.files {
            Files::Log(_) => self.read_on()?,
            Files::Project(project) => {
                if let Some(graph) = project.refresh()? {
                    self.replace_graph(graph);
                }
            }
        }
        if let Some(meaning) = &mut self.meaning {
            meaning.catch_up()?;
        }
        Ok(())
    }

    /// Reads what was added to the log.
    fn read_on(&mut self) -> Result<()> {
        let Files::Log(log) = &self.files else {
            return Ok(());
        };
        let position = self.header.as_ref().map(|h| (h.generation, self.end));
        let tail = log.read(position)?;
        if tail.from_start {
            self.graph = Graph {
                next_id: tail.header.next_id,
                ..Graph::default()
            };
            self.index = Index::default();
            self.keys.clear();
        }
        self.header = Some(tail.header);
        self.end = tail.end;
        self.torn = tail.torn;
        self.apply(tail.events);
        Ok(())
    }

    /// Takes on a graph that was built anew, and indexes only what is worded
    /// differently in it.
    fn replace_graph(&mut self, graph: Graph) {
        let old = std::mem::replace(&mut self.graph, graph);
        for id in old.memories.keys() {
            if !self.graph.memories.contains_key(id) {
                self.index.remove(*id);
                self.keys.remove(id);
            }
        }
        for (id, memory) in &self.graph.memories {
            let same = |old: &Memory| {
                old.summary == memory.summary
                    && old.body == memory.body
                    && old.keywords == memory.keywords
            };
            if !old.memories.get(id).is_some_and(same) {
                self.index.put(memory);
                self.keys.insert(*id, meaning::key(&meaning::text(memory)));
            }
        }
    }

    fn apply(&mut self, events: Vec<Event>) {
        let mut reworded = HashSet::new();
        for event in events {
            if let Action::Save { id, .. } | Action::Correct { id, .. } = event.action {
                reworded.insert(id);
            }
            self.graph.apply(event);
        }
        for id in reworded {
            if let Some(memory) = self.graph.memories.get(&id) {
                self.index.put(memory);
                self.keys.insert(id, meaning::key(&meaning::text(memory)));
            }
        }
    }

    // Working things out.

    pub fn is_project(&self) -> bool {
        matches!(self.files, Files::Project(_))
    }

    fn personal_only(&self) -> Result<()> {
        if self.is_project() {
            return invalid("a project's graph is kept in git, which has every version of it");
        }
        Ok(())
    }

    fn bytes(&self) -> u64 {
        match &self.files {
            Files::Log(_) => self.end,
            Files::Project(project) => {
                let (facts, usage) = project.bytes();
                (facts + usage) as u64
            }
        }
    }

    fn new_id(&self) -> Id {
        match &self.files {
            Files::Log(_) => Id(self.graph.next_id),
            Files::Project(project) => project.new_id(),
        }
    }

    fn memory(&self, id: Id) -> Result<&Memory> {
        match (id.is_in_project(), self.is_project()) {
            (true, false) => {
                return invalid(format!(
                    "{id} is in a project's memory graph, not in this one; use that graph's tools"
                ));
            }
            (false, true) => {
                return invalid(format!(
                    "{id} isn't in this project's memory graph, where ids look like p7f3qkd; \
                     if it is in another graph, use that one's tools"
                ));
            }
            _ => {}
        }
        self.graph.memories.get(&id).ok_or(Error::NotFound(id))
    }

    fn strength(&self, uses: &[Use]) -> f64 {
        self.policy.strength(uses, self.clock.now())
    }

    /// Pinned first, then strongest first, then newest.
    fn by_prominence(&self) -> Vec<Id> {
        let mut order: Vec<(bool, f64, Id)> = self
            .graph
            .memories
            .values()
            .map(|m| (m.pinned, self.strength(&m.uses), m.id))
            .collect();
        order.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(b.2.cmp(&a.2)));
        order.into_iter().map(|(_, _, id)| id).collect()
    }

    fn tiers(&self) -> HashMap<Id, Tier> {
        self.by_prominence()
            .into_iter()
            .enumerate()
            .map(|(place, id)| {
                let memory = &self.graph.memories[&id];
                let strength = self.strength(&memory.uses);
                let tier = if memory.pinned
                    || (strength >= self.policy.hot && place < self.policy.hot_limit)
                {
                    Tier::Hot
                } else if strength >= self.policy.cold {
                    Tier::Warm
                } else {
                    Tier::Cold
                };
                (id, tier)
            })
            .collect()
    }

    /// The memories close to a search in meaning, closest first.
    fn close_to(&self, query: &[f32]) -> Vec<(Id, f64)> {
        let Some(meaning) = &self.meaning else {
            return Vec::new();
        };
        let mut close: Vec<(Id, f64)> = self
            .keys
            .iter()
            .filter_map(|(id, key)| Some((*id, meaning.closeness(*key, query)?)))
            .filter(|(_, closeness)| *closeness >= CLOSE_ENOUGH)
            .collect();
        close.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
        close
    }

    fn hit(&self, id: Id, tiers: &HashMap<Id, Tier>, via: Option<Via>) -> Hit {
        let memory = &self.graph.memories[&id];
        Hit {
            id,
            summary: memory.summary.clone(),
            date: memory.date.clone(),
            tier: tiers[&id],
            pinned: memory.pinned,
            unsettled: !memory.apart.is_empty(),
            via,
        }
    }

    fn neighbours(&self, id: Id, tiers: &HashMap<Id, Tier>) -> Vec<Neighbour> {
        self.linked_to(id)
            .map(|link| Neighbour {
                link: via_of(link),
                linked_by: link.is_stated().then(|| link.made_by().clone()),
                hit: self.hit(link.other(id), tiers, None),
            })
            .collect()
    }

    /// The last few other memories opened in this session, latest first.
    fn opened_just_before(&self, id: Id, session: Option<&str>, now: Millis) -> Vec<Id> {
        let Some(session) = session else {
            return Vec::new();
        };
        let mut recent: Vec<(Millis, Id)> = self
            .graph
            .memories
            .values()
            .filter(|m| m.id != id)
            .filter_map(|m| {
                let mut opens = m.uses[1..].iter().rev();
                let open = opens.find(|u| u.session.as_deref() == Some(session))?;
                (now - open.at <= TOGETHER_WITHIN).then_some((open.at, m.id))
            })
            .collect();
        recent.sort_unstable_by(|a, b| b.cmp(a));
        recent.truncate(TOGETHER_MOST);
        recent.into_iter().map(|(_, id)| id).collect()
    }

    /// The links of a memory, strongest first. One that Claude didn't state is
    /// left out once it has faded as far as a cold memory.
    fn linked_to(&self, id: Id) -> impl Iterator<Item = &Link> {
        let mut links: Vec<(f64, &Link)> = self
            .graph
            .links_of(id)
            .map(|link| (self.strength(&link.uses), link))
            .filter(|(strength, link)| link.is_stated() || *strength >= self.policy.cold)
            .collect();
        links.sort_by(|a, b| b.0.total_cmp(&a.0));
        links.into_iter().map(|(_, link)| link)
    }

    /// Adds what the best matches are linked to, so a fact can be found through
    /// its neighbour. How well a match fits the words decides where it and its
    /// neighbours go. Link strength decides which neighbours come along when a
    /// memory has many, and which of them is first.
    fn with_linked(&self, matches: &[Match], limit: usize) -> Vec<Hit> {
        let mut found: Vec<(Id, f64, Option<Via>)> =
            matches.iter().map(|m| (m.id, m.score, None)).collect();
        let mut place: HashMap<Id, usize> = found
            .iter()
            .enumerate()
            .map(|(i, (id, ..))| (*id, i))
            .collect();
        for near in matches.iter().take(SPREAD_FROM) {
            let links = self
                .linked_to(near.id)
                .filter(|l| l.is_stated() || l.uses.len() >= TOGETHER_SESSIONS);
            for link in links.take(SPREAD_TO) {
                let id = link.other(near.id);
                let score = near.score * SPREAD_SHARE;
                match place.get(&id) {
                    Some(&i) => found[i].1 = found[i].1.max(score),
                    None => {
                        place.insert(id, found.len());
                        found.push((id, score, Some(via_of(link))));
                    }
                }
            }
        }
        // Equal scores keep their order, which is the strongest link first.
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        let tiers = self.tiers();
        found
            .into_iter()
            .take(limit)
            .map(|(id, _, via)| self.hit(id, &tiers, via))
            .collect()
    }
}

/// Puts matches by word and by meaning in one order. Each kind is measured
/// against its own best, so neither drowns out the other, and a memory that
/// matches both ways goes ahead of one that matches one way.
fn blend(words: Vec<Match>, close: Vec<(Id, f64)>) -> Vec<Match> {
    let best_word = words.first().map_or(1.0, |m| m.score);
    let best_close = close.first().map_or(1.0, |(_, closeness)| *closeness);
    let mut all: HashMap<Id, Match> = words
        .into_iter()
        .map(|m| {
            (
                m.id,
                Match {
                    score: m.score / best_word,
                    ..m
                },
            )
        })
        .collect();
    for (id, closeness) in close {
        let found = all.entry(id).or_insert(Match {
            id,
            score: 0.0,
            words: 0,
        });
        found.score += closeness / best_close;
    }
    let mut all: Vec<Match> = all.into_values().collect();
    all.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.id.cmp(&a.id)));
    all
}

fn via_of(link: &Link) -> Via {
    Via {
        from: link.from,
        relation: link.relation.clone(),
        to: link.to,
    }
}

/// Whether an open or a follow should count, given the ones that already did.
fn is_new_use(earlier: &[Use], session: Option<&str>, now: Millis) -> bool {
    !earlier.iter().any(|u| match (&u.session, session) {
        (Some(theirs), Some(ours)) => theirs == ours,
        _ => (now - u.at).abs() < UNNAMED_GAP,
    })
}

fn one_line(name: &str, text: &str, limit: usize) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return invalid(format!("{name} is empty"));
    }
    if text.chars().any(char::is_control) {
        return invalid(format!("{name} has to be one line of plain text"));
    }
    let length = text.chars().count();
    if length > limit {
        return invalid(format!(
            "{name} is {length} characters; the limit is {limit}"
        ));
    }
    Ok(text.to_owned())
}

fn summary(text: &str) -> Result<String> {
    one_line("summary", text, SUMMARY_LIMIT)
}

fn short(name: &str, text: &str) -> Result<String> {
    one_line(name, text, SHORT_LIMIT)
}

fn relation_text(text: &str) -> Result<String> {
    one_line("relation", text, 60)
}

fn body(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return invalid("body is empty");
    }
    let length = text.chars().count();
    if length > BODY_LIMIT {
        return invalid(format!(
            "body is {length} characters; the limit is {BODY_LIMIT}, so split it into linked memories"
        ));
    }
    Ok(text.to_owned())
}

fn keywords(words: &[String]) -> Result<Vec<String>> {
    if words.len() > KEYWORD_LIMIT {
        return invalid(format!(
            "{} keywords; the limit is {KEYWORD_LIMIT}",
            words.len()
        ));
    }
    words.iter().map(|w| one_line("keyword", w, 60)).collect()
}

fn valid_date(text: &str) -> Result<String> {
    let text = text.trim();
    if !is_date(text) {
        return invalid(format!("\"{text}\" is not a date; write it as 2026-12-27"));
    }
    Ok(text.to_owned())
}
