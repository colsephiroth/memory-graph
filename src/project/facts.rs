//! What is known: one JSON line for each save, correction, review and link.
//!
//! Nothing here depends on the order of the lines or on how often one is
//! repeated, so git may put both sides of a merge together any way it likes.
//! For the same reason nothing is undone by taking a line out, because a branch
//! that still has it would bring it back. A line that undoes it is added.

use super::{NAMES, damaged, is_leftover, tag};
use crate::Result;
use crate::model::{Action, Event, Graph, Id, Label, LinkKey, Version};
use crate::store::{SHORT_LIMIT, SUMMARY_LIMIT};
use crate::time::{Millis, date, is_date, parse_stamp, stamp};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const FORMAT: u64 = 1;
const HEADER: &str = "memory-graph";

mod time {
    use super::*;

    pub fn serialize<S: Serializer>(at: &Millis, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&stamp(*at))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Millis, D::Error> {
        let text = String::deserialize(d)?;
        let wrong = || D::Error::custom(format!("\"{text}\" isn't a time like {}", stamp(0)));
        parse_stamp(&text).ok_or_else(wrong)
    }
}

mod id {
    use super::*;

    pub fn serialize<S: Serializer>(id: &Id, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(id)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Id, D::Error> {
        let text = String::deserialize(d)?;
        let id = text.parse().ok().filter(|id: &Id| id.is_in_project());
        id.ok_or_else(|| D::Error::custom(format!("\"{text}\" isn't an id like p7f3qkd")))
    }
}

fn not(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    #[serde(with = "id")]
    save: Id,
    #[serde(with = "time")]
    at: Millis,
    sum: String,
    body: String,
    src: String,
    /// The day it was learned, if that isn't the day it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    day: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    key: Vec<String>,
    #[serde(default, skip_serializing_if = "not")]
    pin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fix {
    #[serde(with = "id")]
    fix: Id,
    #[serde(with = "time")]
    at: Millis,
    /// The corrections it was made on top of. Two that don't know of each other
    /// were made on different branches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    on: Vec<String>,
    why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl Fix {
    fn rewords(&self) -> bool {
        self.sum.is_some() || self.body.is_some() || self.src.is_some() || self.day.is_some()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    #[serde(with = "id")]
    check: Id,
    #[serde(with = "time")]
    at: Millis,
    how: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    #[serde(with = "id")]
    link: Id,
    is: String,
    #[serde(with = "id")]
    to: Id,
    #[serde(with = "time")]
    at: Millis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Unlink {
    #[serde(with = "id")]
    unlink: Id,
    is: String,
    #[serde(with = "id")]
    to: Id,
    #[serde(with = "time")]
    at: Millis,
    /// The links it takes away. One made on another branch meanwhile stays.
    on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

/// Stays for good, and turns away whatever a branch still says about the memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Forget {
    #[serde(with = "id")]
    forget: Id,
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
enum Fact {
    Save(Save),
    Fix(Fix),
    Check(Check),
    Link(Link),
    Unlink(Unlink),
    Forget(Forget),
}

impl Fact {
    /// None for a line that isn't about a memory.
    fn read(line: &str) -> std::result::Result<Option<Self>, String> {
        fn as_a<T: DeserializeOwned>(value: Value) -> std::result::Result<T, String> {
            serde_json::from_value(value).map_err(|e| e.to_string())
        }
        let value: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        // One of the shelves.
        if value.is_string() {
            return Ok(None);
        }
        let has = |name| value.get(name).is_some();
        if let Some(format) = value.get(HEADER) {
            return match format.as_u64() {
                Some(FORMAT) => Ok(None),
                _ => Err("a newer version of memory-graph wrote this file".into()),
            };
        }
        Ok(Some(if has("save") {
            Fact::Save(as_a(value)?)
        } else if has("fix") {
            Fact::Fix(as_a(value)?)
        } else if has("check") {
            Fact::Check(as_a(value)?)
        } else if has("link") {
            Fact::Link(as_a(value)?)
        } else if has("unlink") {
            Fact::Unlink(as_a(value)?)
        } else if has("forget") {
            Fact::Forget(as_a(value)?)
        } else {
            return Err("it isn't a save, fix, check, link, unlink or forget".into());
        }))
    }

    /// The memory it is about, and the one it links that to.
    fn about(&self) -> (Id, Option<Id>) {
        match self {
            Fact::Save(l) => (l.save, None),
            Fact::Fix(l) => (l.fix, None),
            Fact::Check(l) => (l.check, None),
            Fact::Link(l) => (l.link, Some(l.to)),
            Fact::Unlink(l) => (l.unlink, Some(l.to)),
            Fact::Forget(l) => (l.forget, None),
        }
    }

    fn at(&mut self) -> Option<&mut Millis> {
        match self {
            Fact::Save(l) => Some(&mut l.at),
            Fact::Fix(l) => Some(&mut l.at),
            Fact::Check(l) => Some(&mut l.at),
            Fact::Link(l) => Some(&mut l.at),
            Fact::Unlink(l) => Some(&mut l.at),
            Fact::Forget(_) => None,
        }
    }

    fn place(&mut self) -> Result<Place> {
        let text = serde_json::to_string(self).map_err(std::io::Error::from)?;
        let kind = match self {
            Fact::Save(_) | Fact::Forget(_) => 0,
            Fact::Fix(_) | Fact::Check(_) => 1,
            Fact::Link(_) | Fact::Unlink(_) => 2,
        };
        Ok((self.about().0, kind, self.at().map_or(0, |at| *at), text))
    }
}

/// Where a line goes: by memory, first what it says and then its links, each in
/// the order it was written. Ids are random, so what two branches add mostly
/// ends up in different places.
type Place = (Id, u8, Millis, String);

#[derive(Default)]
pub struct Facts {
    lines: BTreeMap<Place, Fact>,
    forgotten: BTreeSet<Id>,
}

impl Facts {
    pub fn read(text: &str) -> Result<Self> {
        let mut facts = Self::default();
        for (n, line) in text.lines().enumerate() {
            if line.trim().is_empty() || is_leftover(line) {
                continue;
            }
            match Fact::read(line) {
                Ok(Some(fact)) => facts.put(fact)?,
                Ok(None) => {}
                Err(e) => return Err(damaged(super::FACTS, n, &e)),
            }
        }
        facts.drop_forgotten();
        Ok(facts)
    }

    /// The whole file. A few lines that never change stand between the rest, so
    /// that two branches adding to a small file don't add in the same place.
    pub fn write(&self) -> String {
        let mut out = format!("{{\"{HEADER}\":{FORMAT}}}\n");
        let mut lines = self.lines.keys().peekable();
        for shelf in NAMES {
            out.push_str(&format!("\"{}\"\n", *shelf as char));
            let here = |place: &&Place| place.0.to_string().as_bytes().get(1) == Some(shelf);
            while let Some(place) = lines.next_if(here) {
                out.push_str(&place.3);
                out.push('\n');
            }
        }
        out
    }

    fn put(&mut self, mut fact: Fact) -> Result<()> {
        if let Fact::Forget(l) = &fact {
            self.forgotten.insert(l.forget);
        }
        self.lines.insert(fact.place()?, fact);
        Ok(())
    }

    /// Adds something new. A line is known by what is in it, so one that would
    /// be the same as an earlier one is dated a second later.
    fn add(&mut self, mut fact: Fact) -> Result<()> {
        if let Some(at) = fact.at() {
            *at -= at.rem_euclid(1000);
        }
        while self.lines.contains_key(&fact.place()?) {
            match fact.at() {
                Some(at) => *at += 1000,
                None => break,
            }
        }
        self.put(fact)
    }

    fn drop_forgotten(&mut self) {
        let forgotten = &self.forgotten;
        self.lines.retain(|_, fact| {
            let (id, to) = fact.about();
            let gone = forgotten.contains(&id) || to.is_some_and(|to| forgotten.contains(&to));
            !gone || matches!(fact, Fact::Forget(_))
        });
    }

    /// Whether an id was ever used, as far as this file shows.
    pub fn knows(&self, id: Id) -> bool {
        self.of(id).next().is_some()
    }

    fn of(&self, id: Id) -> impl Iterator<Item = (&str, &Fact)> {
        let from = (id, 0, Millis::MIN, String::new());
        let lines = self.lines.range(from..);
        lines
            .take_while(move |(place, _)| place.0 == id)
            .map(|(place, fact)| (place.3.as_str(), fact))
    }

    fn fixes(&self, id: Id) -> Vec<(String, &Fix)> {
        let fixes = self.of(id).filter_map(|(text, fact)| match fact {
            Fact::Fix(fix) => Some((tag(text), fix)),
            _ => None,
        });
        fixes.collect()
    }

    /// The links from a memory that nothing has taken away.
    fn standing(&self, from: Id) -> Vec<(String, &Link)> {
        let mut removed = HashSet::new();
        for (_, fact) in self.of(from) {
            if let Fact::Unlink(unlink) = fact {
                removed.extend(unlink.on.iter().cloned());
            }
        }
        let links = self.of(from).filter_map(|(text, fact)| match fact {
            Fact::Link(link) => Some((tag(text), link)),
            _ => None,
        });
        links.filter(|(tag, _)| !removed.contains(tag)).collect()
    }

    /// Adds what an action changes. Opens are kept elsewhere.
    pub fn act(&mut self, action: Action, label: &Label, at: Millis) -> Result<()> {
        let by = label.by.clone().or_else(|| label.app.clone());
        let model = label.model.clone();
        let fact = match action {
            Action::Save {
                id,
                summary,
                body,
                source,
                date: day,
                keywords,
                pinned,
            } => Fact::Save(Save {
                save: id,
                at,
                sum: summary,
                body,
                src: source,
                day: (day != date(at)).then_some(day),
                key: keywords,
                pin: pinned,
                by,
                model,
            }),
            Action::Correct {
                id,
                reason,
                reviewed: true,
                ..
            } => Fact::Check(Check {
                check: id,
                at,
                how: reason,
                by,
                model,
            }),
            Action::Correct {
                id,
                reason,
                summary,
                body,
                source,
                date,
                keywords,
                pinned,
                reviewed: false,
            } => {
                let fixes = self.fixes(id);
                let known: HashSet<&String> = fixes.iter().flat_map(|(_, fix)| &fix.on).collect();
                let latest = fixes.iter().map(|(tag, _)| tag);
                let on = latest.filter(|tag| !known.contains(tag)).cloned().collect();
                Fact::Fix(Fix {
                    fix: id,
                    at,
                    on,
                    why: reason,
                    sum: summary,
                    body,
                    src: source,
                    day: date,
                    key: keywords,
                    pin: pinned,
                    by,
                    model,
                })
            }
            Action::Link {
                from, to, relation, ..
            } => Fact::Link(Link {
                link: from,
                is: relation,
                to,
                at,
                by,
                model,
            }),
            Action::Unlink { from, to, relation } => {
                let standing = self.standing(from).into_iter();
                let these = standing.filter(|(_, link)| link.to == to && link.is == relation);
                let on = these.map(|(tag, _)| tag).collect();
                Fact::Unlink(Unlink {
                    unlink: from,
                    is: relation,
                    to,
                    at,
                    on,
                    by,
                    model,
                })
            }
            Action::Open { .. } | Action::Follow { .. } => return Ok(()),
        };
        self.add(fact)
    }

    pub fn forget(&mut self, id: Id) -> Result<()> {
        self.put(Fact::Forget(Forget { forget: id }))?;
        self.drop_forgotten();
        Ok(())
    }

    /// Builds the graph up from nothing. What is wrong with a line that somebody
    /// wrote by hand, such as a summary of two lines, is put right here.
    pub fn graph(&self) -> Graph {
        let mut graph = Graph::default();
        let ids: BTreeSet<Id> = self.lines.keys().map(|place| place.0).collect();
        for id in &ids {
            self.build(*id, &mut graph);
        }
        for id in ids {
            let mut links = self.standing(id);
            links.sort_by_key(|(_, link)| link.at);
            for (_, link) in links {
                let key = LinkKey {
                    from: id,
                    to: link.to,
                    relation: flat(&link.is, SHORT_LIMIT),
                };
                let both = [key.from, key.to];
                let known = both.iter().all(|id| graph.memories.contains_key(id));
                // Two branches may have stated the same link. The first counts.
                if known && key.from != key.to && !graph.links.contains_key(&key) {
                    graph.apply(Event {
                        at: link.at,
                        label: label(&link.by, &link.model),
                        action: Action::Link {
                            from: key.from,
                            to: key.to,
                            relation: key.relation,
                            session: None,
                        },
                    });
                }
            }
        }
        graph
    }

    fn build(&self, id: Id, graph: &mut Graph) {
        let mut saves = self.of(id).filter_map(|(_, fact)| match fact {
            Fact::Save(save) => Some(save),
            _ => None,
        });
        // Without its save there is nothing to correct or link.
        let Some(save) = saves.next() else {
            return;
        };
        graph.apply(saved(save));
        // By far the likeliest way to get here is a line edited by hand on two
        // branches. By chance, two memories share an id once in 729 million.
        let again: Vec<Fix> = saves.map(as_fix).collect();
        let mut fixes = self.fixes(id);
        fixes.extend(again.iter().map(|fix| (String::new(), fix)));
        let fixes = in_order(fixes);
        for (_, fix) in &fixes {
            graph.apply(fixed(fix));
        }
        let apart = apart(save, &fixes);
        if let Some(memory) = graph.memories.get_mut(&id) {
            memory.apart = apart;
        }
        for (_, fact) in self.of(id) {
            if let Fact::Check(check) = fact {
                graph.apply(Event {
                    at: check.at,
                    label: label(&check.by, &check.model),
                    action: Action::Correct {
                        id,
                        reason: flat(&check.how, SHORT_LIMIT),
                        summary: None,
                        body: None,
                        source: None,
                        date: None,
                        keywords: None,
                        pinned: None,
                        reviewed: true,
                    },
                });
            }
        }
    }
}

/// Puts corrections after those they were made on top of. Where that leaves a
/// choice, the earlier goes first, so the later of two made apart is shown.
/// Clocks on two machines may differ, which is why time alone won't do.
fn in_order(mut left: Vec<(String, &Fix)>) -> Vec<(String, &Fix)> {
    left.sort_by(|a, b| (a.1.at, &a.0).cmp(&(b.1.at, &b.0)));
    let mut order = Vec::new();
    while !left.is_empty() {
        let waiting: HashSet<&String> = left.iter().map(|(tag, _)| tag).collect();
        let ready = |(_, fix): &(String, &Fix)| !fix.on.iter().any(|on| waiting.contains(on));
        // A name comes from what is in the line, so no two can wait for each
        // other. Taking the first anyway would only be a different order.
        let next = left.iter().position(ready).unwrap_or(0);
        order.push(left.remove(next));
    }
    order
}

/// The versions besides the one shown that nobody has settled yet.
fn apart(save: &Save, fixes: &[(String, &Fix)]) -> Vec<Version> {
    let place: HashMap<&str, usize> = fixes
        .iter()
        .enumerate()
        .map(|(i, (tag, _))| (tag.as_str(), i))
        .collect();
    // For each correction, all the ones it builds on.
    let mut below: Vec<BTreeSet<usize>> = Vec::new();
    for (_, fix) in fixes {
        let mut all = BTreeSet::new();
        for on in fix.on.iter().filter_map(|on| place.get(on.as_str())) {
            all.insert(*on);
            all.extend(below.get(*on).into_iter().flatten());
        }
        below.push(all);
    }
    let settled: BTreeSet<usize> = (0..fixes.len())
        .filter(|i| fixes[*i].1.rewords())
        .flat_map(|i| below[i].iter().copied())
        .collect();
    let mut open: Vec<usize> = (0..fixes.len())
        .filter(|i| fixes[*i].1.rewords() && !settled.contains(i))
        .collect();
    // The last is the one shown.
    open.pop();
    let version = |last: usize| {
        let mut graph = Graph::default();
        graph.apply(saved(save));
        for step in below[last].iter().copied().chain([last]) {
            graph.apply(fixed(fixes[step].1));
        }
        let memory = graph.memories.remove(&save.save)?;
        let fix = fixes[last].1;
        Some(Version {
            summary: memory.summary,
            body: memory.body,
            source: memory.source,
            date: memory.date,
            corrected_at: fix.at,
            corrected_by: label(&fix.by, &fix.model),
            reason: flat(&fix.why, SHORT_LIMIT),
        })
    };
    open.into_iter().filter_map(version).collect()
}

fn saved(save: &Save) -> Event {
    let day = save.day.clone().filter(|day| is_date(day));
    Event {
        at: save.at,
        label: label(&save.by, &save.model),
        action: Action::Save {
            id: save.save,
            summary: flat(&save.sum, SUMMARY_LIMIT),
            body: save.body.clone(),
            source: flat(&save.src, SHORT_LIMIT),
            date: day.unwrap_or_else(|| date(save.at)),
            keywords: flat_all(&save.key),
            pinned: save.pin,
        },
    }
}

fn fixed(fix: &Fix) -> Event {
    let short = |text: &Option<String>, limit| text.as_ref().map(|text| flat(text, limit));
    Event {
        at: fix.at,
        label: label(&fix.by, &fix.model),
        action: Action::Correct {
            id: fix.fix,
            reason: flat(&fix.why, SHORT_LIMIT),
            summary: short(&fix.sum, SUMMARY_LIMIT),
            body: fix.body.clone(),
            source: short(&fix.src, SHORT_LIMIT),
            date: fix.day.clone().filter(|day| is_date(day)),
            keywords: fix.key.as_deref().map(flat_all),
            pinned: fix.pin,
            reviewed: false,
        },
    }
}

fn as_fix(save: &Save) -> Fix {
    Fix {
        fix: save.save,
        at: save.at,
        on: vec![],
        why: "saved a second time under the same id".into(),
        sum: Some(save.sum.clone()),
        body: Some(save.body.clone()),
        src: Some(save.src.clone()),
        day: save.day.clone(),
        key: Some(save.key.clone()),
        pin: Some(save.pin),
        by: save.by.clone(),
        model: save.model.clone(),
    }
}

fn label(by: &Option<String>, model: &Option<String>) -> Label {
    Label::new(by.as_deref(), model.as_deref(), None)
}

fn flat_all(texts: &[String]) -> Vec<String> {
    texts.iter().map(|text| flat(text, SHORT_LIMIT)).collect()
}

/// These lines are shown at the start of a session, and anyone's pull request
/// can add one. So none may pass for more than the one line it is.
fn flat(text: &str, limit: usize) -> String {
    let text: String = text.chars().take(limit).collect();
    text.replace(
        |c: char| c.is_control() || "\u{2028}\u{2029}".contains(c),
        " ",
    )
}
