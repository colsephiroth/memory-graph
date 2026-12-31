//! How much it is used, which is all that strength comes from.
//!
//! There is one line for each session and day, with the memories it opened, in
//! order. Connections aren't written down, because they follow from that order.
//! As with the facts, neither the order of the lines nor a repeated one matters.
//!
//! ```text
//! 2026-08 p7f3qkd*14 p9mmz2c    a month folded into totals: 14 opens, and 1
//! x7k2pd 2026-12-31 p7f3qkd p9mmz2c / pb40wvn    a session
//! - 2026-12-31 p7f3qkd    opens without a session
//! ```
//!
//! After a `/`, more than an hour had passed. `p7f3qkd>p9mmz2c` is an open that
//! came from following the link between the two. In a month's totals,
//! `p7f3qkd+p9mmz2c*3+pb40wvn` says that the first was opened together with the
//! second by 3 sessions and with the third by 1.

use super::{NAMES, damaged, is_leftover};
use crate::model::{Graph, Id, Use, code};
use crate::store::TOGETHER_MOST;
use crate::time::{DAY, Millis, day_start};
use crate::{Label, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

const HEADER: &str = "memory-graph use 1";
const NO_SESSION: &str = "-";

/// Memories opened together by one session only are most likely a coincidence,
/// so a total leaves those out. There would be more of them than of opens.
const WORTH_KEEPING: usize = 2;

type Pair = (Id, Id);

fn pair(a: Id, b: Id) -> Pair {
    (a.min(b), a.max(b))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Pause,
    Open(Id),
    Follow { from: Id, to: Id },
}

#[derive(Clone, Default)]
struct Totals {
    opens: BTreeMap<Id, usize>,
    pairs: BTreeMap<Pair, usize>,
}

/// Session and day.
type Key = (String, String);

/// A memory or a pair of them, used once by a session, on that day.
type Used<T> = (T, String, String);

#[derive(Default)]
pub struct Usage {
    months: BTreeMap<String, Totals>,
    /// More than one version of a line is what two branches leave when they
    /// both carried on with the same session.
    sessions: BTreeMap<Key, Vec<Vec<Step>>>,
}

/// What an open adds.
pub struct Added {
    pub counted: bool,
    pub connected: Vec<Id>,
}

impl Usage {
    pub fn read(text: &str) -> Result<Self> {
        let mut usage = Self::default();
        for (n, line) in text.lines().enumerate() {
            if line == HEADER || is_leftover(line) {
                continue;
            }
            let mut words = line.split_ascii_whitespace();
            let Some(first) = words.next() else {
                continue;
            };
            // One of the shelves.
            if first.len() == 2 && line.len() == 2 {
                continue;
            }
            let wrong = |what: &str| damaged(super::USE, n, what);
            if line.starts_with("memory-graph") {
                return Err(wrong("a newer version of memory-graph wrote this file"));
            }
            if day_start(&format!("{first}-01")).is_some() {
                let totals = usage.months.entry(first.to_owned()).or_default();
                for word in words {
                    totals
                        .add(word)
                        .ok_or_else(|| wrong(&format!("\"{word}\" isn't a total")))?;
                }
                continue;
            }
            let day = words.next().filter(|day| day_start(day).is_some());
            let day = day.ok_or_else(|| wrong("there is no date"))?;
            if first != NO_SESSION && code::read(first).is_none() {
                return Err(wrong(&format!("\"{first}\" isn't a session")));
            }
            let steps = words
                .map(|word| step(word).ok_or_else(|| wrong(&format!("\"{word}\" isn't an open"))))
                .collect::<Result<Vec<_>>>()?;
            let key = (first.to_owned(), day.to_owned());
            usage.sessions.entry(key).or_default().push(steps);
        }
        usage.tidy_up();
        Ok(usage)
    }

    fn tidy_up(&mut self) {
        // Once a month is folded, a session from it was either counted there or
        // comes from a branch that was merged long after. Counting the first
        // twice would be worse than missing the second, whose opens are too old
        // to matter much.
        let months = &self.months;
        self.sessions
            .retain(|(_, day), _| !months.contains_key(&day[..7]));
        for versions in self.sessions.values_mut() {
            versions.sort();
            // A shorter version is what the longer one was before it went on.
            let all = versions.clone();
            versions.dedup();
            versions.retain(|v| !all.iter().any(|o| o.len() > v.len() && o.starts_with(v)));
        }
    }

    /// The whole file. Sessions go by name, which is random, among lines that
    /// never change. That keeps what two branches add apart, so git can merge it
    /// even where it has not been told to keep both sides.
    pub fn write(&self) -> String {
        let mut out = format!("{HEADER}\n");
        for (month, totals) in &self.months {
            out.push_str(month);
            let times = |count: &usize| match count {
                1 => String::new(),
                _ => format!("*{count}"),
            };
            for (id, count) in &totals.opens {
                let _ = write!(out, " {id}{}", times(count));
            }
            let mut first = None;
            for ((a, b), count) in &totals.pairs {
                if first != Some(a) {
                    let _ = write!(out, " {a}");
                    first = Some(a);
                }
                let _ = write!(out, "+{b}{}", times(count));
            }
            out.push('\n');
        }
        let mut sessions = self.sessions.iter().peekable();
        while let Some(session) = sessions.next_if(|((name, _), _)| name == NO_SESSION) {
            write_session(&mut out, session);
        }
        for a in NAMES {
            for b in NAMES {
                let shelf: String = [*a, *b].map(char::from).iter().collect();
                let _ = writeln!(out, "{shelf}");
                while let Some(session) =
                    sessions.next_if(|((name, _), _)| name.starts_with(&shelf))
                {
                    write_session(&mut out, session);
                }
            }
        }
        out
    }

    /// Notes an open, unless it adds nothing. `goes_on` says that the session
    /// opened something else within the hour.
    pub fn open(
        &mut self,
        session: Option<&str>,
        day: &str,
        id: Id,
        via: Option<Id>,
        goes_on: bool,
    ) -> Option<Added> {
        let name = session.unwrap_or(NO_SESSION);
        let key = (name.to_owned(), day.to_owned());
        let (mut opened, mut together) = (BTreeSet::new(), BTreeSet::new());
        for ((_, other), versions) in self.of_session(name) {
            // Without a session, each day stands for one.
            if session.is_some() || other == day {
                for steps in versions {
                    opened.extend(opens(steps));
                    together.extend(pairs(steps, session.is_some()));
                }
            }
        }
        let mut steps = self.sessions.get(&key).and_then(|v| v.last().cloned());
        let steps = steps.get_or_insert_default();
        if session.is_some() && !goes_on && !steps.is_empty() {
            steps.push(Step::Pause);
        }
        let without = pairs_with(id, steps, Step::Open(id), session.is_some());
        steps.push(match via {
            Some(from) if from != id && !without.contains(&from) => Step::Follow { from, to: id },
            _ => Step::Open(id),
        });
        let last = steps[steps.len() - 1];
        let mut connected = pairs_with(id, &steps[..steps.len() - 1], last, session.is_some());
        connected.retain(|other| !together.contains(&pair(id, *other)));
        let counted = !opened.contains(&id);
        if !counted && connected.is_empty() {
            return None;
        }
        let versions = self.sessions.entry(key).or_default();
        versions.pop();
        versions.push(steps.clone());
        Some(Added { counted, connected })
    }

    fn of_session(&self, name: &str) -> impl Iterator<Item = (&Key, &Vec<Vec<Step>>)> {
        let from = (name.to_owned(), String::new());
        let sessions = self.sessions.range(from..);
        sessions.take_while(move |((other, _), _)| other == name)
    }

    /// Every use that isn't in a total yet, once for each session.
    fn uses(&self) -> (Vec<Used<Id>>, Vec<Used<Pair>>) {
        // Days come in order, so the first one stays.
        let (mut all_opens, mut all_pairs) = (BTreeMap::new(), BTreeMap::new());
        for ((name, day), versions) in &self.sessions {
            let named = name != NO_SESSION;
            let once = if named { name.clone() } else { day.clone() };
            for steps in versions {
                for id in opens(steps) {
                    let key = (once.clone(), id);
                    all_opens.entry(key).or_insert((name, day));
                }
                for pair in pairs(steps, named) {
                    let key = (once.clone(), pair);
                    all_pairs.entry(key).or_insert((name, day));
                }
            }
        }
        fn list<T>(all: BTreeMap<(String, T), (&String, &String)>) -> Vec<Used<T>> {
            all.into_iter()
                .map(|((_, what), (name, day))| (what, name.clone(), day.clone()))
                .collect()
        }
        (list(all_opens), list(all_pairs))
    }

    /// Adds the uses to a graph that has only the facts so far.
    pub fn strengthen(&self, graph: &mut Graph) {
        let used = |at: Millis, session: Option<String>| Use {
            at,
            session,
            label: Label::default(),
        };
        let (mut opens, mut pairs) = (Vec::new(), Vec::new());
        for (month, totals) in &self.months {
            // Close enough by the time a month is folded.
            let middle = day_start(&format!("{month}-15")).unwrap_or_default() + DAY / 2;
            for (id, count) in &totals.opens {
                opens.extend((0..*count).map(|_| (*id, used(middle, None))));
            }
            for (pair, count) in &totals.pairs {
                pairs.extend((0..*count).map(|_| (*pair, used(middle, None))));
            }
        }
        let (new_opens, new_pairs) = self.uses();
        let used = |name: String, day: &str| {
            let noon = day_start(day).unwrap_or_default() + DAY / 2;
            used(noon, (name != NO_SESSION).then_some(name))
        };
        opens.extend(
            new_opens
                .into_iter()
                .map(|(id, s, day)| (id, used(s, &day))),
        );
        pairs.extend(new_pairs.into_iter().map(|(p, s, day)| (p, used(s, &day))));
        opens.sort_by_key(|(_, used)| used.at);
        pairs.sort_by_key(|(_, used)| used.at);
        for (id, used) in opens {
            // Whatever isn't there was forgotten, or never merged.
            if let Some(memory) = graph.memories.get_mut(&id) {
                memory.uses.push(used);
            }
        }
        for ((a, b), used) in pairs {
            if graph.memories.contains_key(&a) && graph.memories.contains_key(&b) {
                graph.use_together(a, b, used);
            }
        }
    }

    /// Folds every month that ended before a day into totals, and says how many
    /// session lines that replaced.
    pub fn fold(&mut self, before: Millis, graph: &Graph) -> usize {
        let is_old = |day: &str| {
            let first = day_start(&format!("{}-01", &day[..7])).unwrap_or(Millis::MAX);
            // A month ends at most 31 days after it starts.
            first.saturating_add(31 * DAY) <= before
        };
        let (opens, pairs) = self.uses();
        let mut sessions_with: BTreeMap<Pair, usize> = BTreeMap::new();
        for totals in self.months.values() {
            for (pair, count) in &totals.pairs {
                *sessions_with.entry(*pair).or_default() += count;
            }
        }
        for (pair, ..) in &pairs {
            *sessions_with.entry(*pair).or_default() += 1;
        }
        let old = |day: &String| is_old(day).then(|| day[..7].to_owned());
        let lines = self.sessions.keys().filter(|(_, day)| is_old(day)).count();
        // A month that has nothing left to count is folded all the same, or its
        // lines would come back from a branch.
        for (_, day) in self.sessions.keys() {
            if let Some(month) = old(day) {
                self.months.entry(month).or_default();
            }
        }
        for (id, _, day) in opens {
            if let Some(month) = old(&day)
                && graph.memories.contains_key(&id)
            {
                let totals = self.months.entry(month).or_default();
                *totals.opens.entry(id).or_default() += 1;
            }
        }
        for (pair, _, day) in pairs {
            if let Some(month) = old(&day)
                && sessions_with[&pair] >= WORTH_KEEPING
                && [pair.0, pair.1]
                    .iter()
                    .all(|id| graph.memories.contains_key(id))
            {
                let totals = self.months.entry(month).or_default();
                *totals.pairs.entry(pair).or_default() += 1;
            }
        }
        self.sessions.retain(|(_, day), _| !is_old(day));
        lines
    }

    /// How many session lines a fold would replace.
    pub fn foldable(&self, before: Millis) -> usize {
        let mut copy = Self {
            months: BTreeMap::new(),
            sessions: self.sessions.clone(),
        };
        copy.fold(before, &Graph::default())
    }
}

impl Totals {
    /// Two branches that folded the same month each have a total for it, mostly
    /// of the same sessions. So the higher one holds, not both together.
    fn add(&mut self, word: &str) -> Option<()> {
        let counted = |word: &str| -> Option<(Id, usize)> {
            let (what, count) = match word.split_once('*') {
                Some((what, count)) => (what, count.parse().ok().filter(|n| *n < 1_000_000)?),
                None => (word, 1),
            };
            Some((id(what)?, count))
        };
        let (first, others) = match word.split_once('+') {
            Some((first, others)) => (first, others.split('+')),
            None => {
                let (id, count) = counted(word)?;
                let place = self.opens.entry(id).or_default();
                *place = count.max(*place);
                return Some(());
            }
        };
        let first = id(first)?;
        for other in others {
            let (other, count) = counted(other)?;
            let place = self.pairs.entry(pair(first, other)).or_default();
            *place = count.max(*place);
        }
        Some(())
    }
}

fn id(word: &str) -> Option<Id> {
    word.parse().ok().filter(|id: &Id| id.is_in_project())
}

fn step(word: &str) -> Option<Step> {
    if word == "/" {
        return Some(Step::Pause);
    }
    Some(match word.split_once('>') {
        Some((from, to)) => Step::Follow {
            from: id(from)?,
            to: id(to)?,
        },
        None => Step::Open(id(word)?),
    })
}

fn write_session(out: &mut String, ((name, day), versions): (&Key, &Vec<Vec<Step>>)) {
    for steps in versions {
        let _ = write!(out, "{name} {day}");
        for step in steps {
            let _ = match step {
                Step::Pause => write!(out, " /"),
                Step::Open(id) => write!(out, " {id}"),
                Step::Follow { from, to } => write!(out, " {from}>{to}"),
            };
        }
        out.push('\n');
    }
}

fn opens(steps: &[Step]) -> impl Iterator<Item = Id> {
    steps.iter().filter_map(|step| match step {
        Step::Pause => None,
        Step::Open(id) | Step::Follow { to: id, .. } => Some(*id),
    })
}

/// Which memories one more step connects its own to, given the ones before it:
/// the last few others since the last pause, latest first, and the one whose
/// link was followed.
fn pairs_with(id: Id, before: &[Step], step: Step, named: bool) -> Vec<Id> {
    let mut others = Vec::new();
    if named {
        let recent = before.iter().rev().take_while(|s| **s != Step::Pause);
        for other in recent.flat_map(|s| opens(std::slice::from_ref(s))) {
            if others.len() == TOGETHER_MOST {
                break;
            }
            if other != id && !others.contains(&other) {
                others.push(other);
            }
        }
    }
    if let Step::Follow { from, .. } = step
        && from != id
        && !others.contains(&from)
    {
        others.push(from);
    }
    others
}

fn pairs(steps: &[Step], named: bool) -> Vec<Pair> {
    let mut all = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        for id in opens(std::slice::from_ref(step)) {
            let others = pairs_with(id, &steps[..i], *step, named);
            all.extend(others.into_iter().map(|other| pair(id, other)));
        }
    }
    all
}
