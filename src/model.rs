//! What is stored, and how the logged events build it up.

use crate::time::Millis;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

/// The relation of a link made only because two memories were opened together.
pub const TOGETHER: &str = "opened with";

/// Shown as `m42`, or as `p7f3qkd` in a project's graph. Ids are never reused,
/// even after a memory is forgotten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(pub u64);

/// Set in the ids of a project's graph, so that no memory there can be taken
/// for one in a personal graph.
const PROJECT: u64 = 1 << 63;

impl Id {
    /// Any number will do. Branches can't agree on the next number in a row, so
    /// ids in a project's graph are picked at random from 729 million.
    pub(crate) fn in_project(any: u64) -> Self {
        Id(PROJECT | (any % code::COUNT))
    }

    pub fn is_in_project(self) -> bool {
        self.0 & PROJECT != 0
    }
}

/// Six digits and letters. Without vowels they don't spell anything, and
/// without o and l nothing looks like a 0 or a 1.
pub(crate) mod code {
    pub const LETTERS: &[u8; 30] = b"0123456789bcdfghjkmnpqrstvwxyz";
    pub const LENGTH: usize = 6;
    pub const COUNT: u64 = 30u64.pow(LENGTH as u32);

    pub fn write(mut number: u64) -> String {
        let mut text = [0; LENGTH];
        for place in text.iter_mut().rev() {
            *place = LETTERS[(number % 30) as usize];
            number /= 30;
        }
        text.into_iter().map(char::from).collect()
    }

    pub fn read(text: &str) -> Option<u64> {
        if text.len() != LENGTH {
            return None;
        }
        text.bytes().try_fold(0, |number, letter| {
            let digit = LETTERS.iter().position(|l| *l == letter)?;
            Some(number * 30 + digit as u64)
        })
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.is_in_project() {
            true => write!(f, "p{}", code::write(self.0 & !PROJECT)),
            false => write!(f, "m{}", self.0),
        }
    }
}

impl FromStr for Id {
    type Err = crate::Error;

    fn from_str(text: &str) -> crate::Result<Self> {
        let project = text.trim().to_lowercase();
        if let Some(number) = project.strip_prefix('p').and_then(code::read) {
            return Ok(Id(PROJECT | number));
        }
        let digits = text.trim().trim_start_matches(['m', 'M']);
        digits.parse().map(Id).map_err(|_| {
            crate::Error::Invalid(format!(
                "\"{text}\" is not a memory id; ids look like m42, or p7f3qkd in a project's graph"
            ))
        })
    }
}

/// Room for "Claude Code on a machine, in a project", and for a model's name.
const LABEL_LIMIT: usize = 100;

/// Who did something, by their own account. Nobody checks it, so it is only
/// ever written down and shown. Nothing may be allowed or refused because of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(default)]
pub struct Label {
    /// Which Claude, in its own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The model it says it runs on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The program that sent the request. Claude Code adds this without being asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

impl Label {
    /// A label that is too long or oddly written is tidied up, because it is
    /// no reason to turn away what came with it.
    pub fn new(by: Option<&str>, model: Option<&str>, app: Option<&str>) -> Self {
        let tidy = |text: &str| {
            let parts = text.split(|c: char| c.is_whitespace() || c.is_control());
            let words: Vec<&str> = parts.filter(|p| !p.is_empty()).collect();
            let text: String = words.join(" ").chars().take(LABEL_LIMIT).collect();
            (!text.is_empty()).then_some(text)
        };
        Self {
            by: by.and_then(tidy),
            model: model.and_then(tidy),
            app: app.and_then(tidy),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What everyone with the same label did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub saved: usize,
    pub corrected: usize,
    pub reviewed: usize,
    /// Links stated or removed.
    pub linked: usize,
    pub opened: usize,
    pub last: Millis,
}

/// One counted use: being saved, being opened, or a link being followed.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub at: Millis,
    pub session: Option<String>,
    pub label: Label,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub id: Id,
    pub summary: String,
    pub body: String,
    /// Where the fact came from.
    pub source: String,
    /// The day the fact was learned.
    pub date: String,
    /// Other words someone might search for.
    pub keywords: Vec<String>,
    /// Always hot, whatever its strength.
    pub pinned: bool,
    pub uses: Vec<Use>,
    /// Earlier versions, oldest first.
    pub history: Vec<Version>,
    /// What it says after corrections that were made on another branch, without
    /// knowing of the one shown. Only a project's graph can have these.
    pub apart: Vec<Version>,
    pub last_review: Option<Review>,
}

/// Somebody checked that a memory still holds. Opening one is not that.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub at: Millis,
    pub label: Label,
    /// What it was checked against.
    pub how: String,
}

/// What a memory said before a correction.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub summary: String,
    pub body: String,
    pub source: String,
    pub date: String,
    pub corrected_at: Millis,
    pub corrected_by: Label,
    pub reason: String,
}

impl Memory {
    /// The first use is the save.
    pub fn saved_by(&self) -> &Label {
        &self.uses[0].label
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LinkKey {
    pub from: Id,
    pub to: Id,
    pub relation: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub from: Id,
    pub to: Id,
    pub relation: String,
    pub uses: Vec<Use>,
}

impl LinkKey {
    /// The plain link between two memories, whichever way round they are given.
    pub fn together(a: Id, b: Id) -> Self {
        Self {
            from: a.min(b),
            to: a.max(b),
            relation: TOGETHER.into(),
        }
    }
}

impl Link {
    /// Claude said how the two relate. Otherwise they were only opened together.
    pub fn is_stated(&self) -> bool {
        self.relation != TOGETHER
    }

    /// Being stated is not a use of the link, so it doesn't stop one counting.
    pub fn times_used(&self) -> &[Use] {
        &self.uses[usize::from(self.is_stated())..]
    }

    pub fn other(&self, id: Id) -> Id {
        if self.from == id { self.to } else { self.from }
    }

    /// The first use is the link being made.
    pub fn made_by(&self) -> &Label {
        &self.uses[0].label
    }
}

/// Versions before 0.2.0 wrote no label, and skip over one when they read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: Millis,
    #[serde(flatten)]
    pub label: Label,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
pub enum Action {
    Save {
        id: Id,
        summary: String,
        body: String,
        source: String,
        date: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keywords: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pinned: bool,
    },
    Correct {
        id: Id,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keywords: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned: Option<bool>,
        /// Nothing changed: it was checked and still holds, and `reason` says
        /// how. It isn't an action of its own, because versions before 0.2.0
        /// refuse a file with one they don't know. They read this as a
        /// correction that changes nothing.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reviewed: bool,
    },
    Open {
        id: Id,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// Has a session only when it was made because both were opened in it.
    Link {
        from: Id,
        to: Id,
        relation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    Unlink {
        from: Id,
        to: Id,
        relation: String,
    },
    /// The two memories were used together, so every link between them was too.
    Follow {
        from: Id,
        to: Id,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
}

impl Action {
    pub fn mentions(&self, wanted: Id) -> bool {
        match self {
            Action::Save { id, .. } | Action::Correct { id, .. } | Action::Open { id, .. } => {
                *id == wanted
            }
            Action::Link { from, to, .. }
            | Action::Unlink { from, to, .. }
            | Action::Follow { from, to, .. } => *from == wanted || *to == wanted,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub memories: BTreeMap<Id, Memory>,
    pub links: BTreeMap<LinkKey, Link>,
    /// Which links touch each memory, in either direction.
    pub touching: BTreeMap<Id, BTreeSet<LinkKey>>,
    pub callers: BTreeMap<Label, Tally>,
    pub next_id: u64,
}

impl Graph {
    pub fn links_of(&self, id: Id) -> impl Iterator<Item = &Link> {
        self.touching
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|key| self.links.get(key))
    }

    /// Counts one use of every link between two memories, making the plain one
    /// if they have none.
    pub fn use_together(&mut self, a: Id, b: Id, used: Use) {
        let keys = self.touching.get(&a).into_iter().flatten();
        let keys: Vec<LinkKey> = keys
            .filter(|key| key.from == b || key.to == b)
            .cloned()
            .collect();
        if keys.is_empty() {
            let key = LinkKey::together(a, b);
            for id in [a, b] {
                self.touching.entry(id).or_default().insert(key.clone());
            }
            let LinkKey { from, to, relation } = key.clone();
            let uses = vec![used];
            self.links.insert(
                key,
                Link {
                    from,
                    to,
                    relation,
                    uses,
                },
            );
            return;
        }
        for key in keys {
            if let Some(link) = self.links.get_mut(&key) {
                link.uses.push(used.clone());
            }
        }
    }

    fn remove_link(&mut self, key: &LinkKey) -> Option<Link> {
        for id in [key.from, key.to] {
            if let Some(keys) = self.touching.get_mut(&id) {
                keys.remove(key);
            }
        }
        self.links.remove(key)
    }

    fn count(&mut self, event: &Event) {
        let tally = self.callers.entry(event.label.clone()).or_default();
        tally.last = tally.last.max(event.at);
        match &event.action {
            Action::Save { .. } => tally.saved += 1,
            Action::Correct { reviewed, .. } if *reviewed => tally.reviewed += 1,
            Action::Correct { .. } => tally.corrected += 1,
            Action::Open { .. } => tally.opened += 1,
            Action::Link { relation, .. } if relation == TOGETHER => {}
            Action::Link { .. } | Action::Unlink { .. } => tally.linked += 1,
            Action::Follow { .. } => {}
        }
    }

    pub fn apply(&mut self, event: Event) {
        self.count(&event);
        let Event { at, label, action } = event;
        match action {
            Action::Save {
                id,
                summary,
                body,
                source,
                date,
                keywords,
                pinned,
            } => {
                self.next_id = self.next_id.max(id.0 + 1);
                let uses = vec![Use {
                    at,
                    session: None,
                    label,
                }];
                self.memories.insert(
                    id,
                    Memory {
                        id,
                        summary,
                        body,
                        source,
                        date,
                        keywords,
                        pinned,
                        uses,
                        history: vec![],
                        apart: vec![],
                        last_review: None,
                    },
                );
            }
            Action::Correct {
                id,
                reason,
                summary,
                body,
                source,
                date,
                keywords,
                pinned,
                reviewed,
            } => {
                let Some(m) = self.memories.get_mut(&id) else {
                    return;
                };
                if reviewed {
                    m.last_review = Some(Review {
                        at,
                        label,
                        how: reason,
                    });
                    return;
                }
                if summary.is_some() || body.is_some() || source.is_some() || date.is_some() {
                    m.history.push(Version {
                        summary: m.summary.clone(),
                        body: m.body.clone(),
                        source: m.source.clone(),
                        date: m.date.clone(),
                        corrected_at: at,
                        corrected_by: label,
                        reason,
                    });
                }
                if let Some(v) = summary {
                    m.summary = v;
                }
                if let Some(v) = body {
                    m.body = v;
                }
                if let Some(v) = source {
                    m.source = v;
                }
                if let Some(v) = date {
                    m.date = v;
                }
                if let Some(v) = keywords {
                    m.keywords = v;
                }
                if let Some(v) = pinned {
                    m.pinned = v;
                }
            }
            Action::Open { id, session } => {
                if let Some(m) = self.memories.get_mut(&id) {
                    m.uses.push(Use { at, session, label });
                }
            }
            Action::Link {
                from,
                to,
                relation,
                session,
            } => {
                let mut uses = vec![Use { at, session, label }];
                // Saying how two memories relate takes the place of the plain
                // link between them, and keeps the strength it had.
                if relation != TOGETHER
                    && let Some(plain) = self.remove_link(&LinkKey::together(from, to))
                {
                    uses.extend(plain.uses);
                }
                let key = LinkKey {
                    from,
                    to,
                    relation: relation.clone(),
                };
                for id in [from, to] {
                    self.touching.entry(id).or_default().insert(key.clone());
                }
                self.links.insert(
                    key,
                    Link {
                        from,
                        to,
                        relation,
                        uses,
                    },
                );
            }
            Action::Unlink { from, to, relation } => {
                self.remove_link(&LinkKey { from, to, relation });
            }
            Action::Follow { from, to, session } => {
                for key in self.touching.get(&from).into_iter().flatten() {
                    if let Some(link) = self.links.get_mut(key).filter(|l| l.other(from) == to) {
                        link.uses.push(Use {
                            at,
                            session: session.clone(),
                            label: label.clone(),
                        });
                    }
                }
            }
        }
    }
}
