//! Finds what a query asks for.
//!
//! It goes through the patterns one step at a time, and checks each condition as
//! soon as everything in it is known. The work is counted, so a query that would
//! take too long is stopped and told how to be narrower.

use super::parse::{Expression, HOPS, Hop, Op, Pattern, Query, Slot, Total, Way, parse};
use super::value::{Value, a_day, duration, write_day};
use super::{Table, plain};
use crate::error::invalid;
use crate::model::{Link, Memory};
use crate::time::{DAY, Millis};
use crate::{Result, Tier};
use std::collections::{BTreeSet, HashMap};

/// Steps, which take well under a second together.
const WORK: usize = 1_000_000;
/// Reading this much text counts as a step.
const TEXT: usize = 256;
/// Values kept while looking, over all matches together.
const KEPT: usize = 1_000_000;
const SHOWN: usize = 25;
const SHOWN_MOST: usize = 200;
/// Room for a cell, so that one long text can't fill the whole answer.
const CELL: usize = 300;

const MEMORY_PROPERTIES: &str = "id, summary, source, keywords, tier, strength, opens, pinned, \
                                 unsettled, learned, saved, corrected, reviewed, opened, by, \
                                 model, and body in WHERE";
const LINK_PROPERTIES: &str = "relation, strength, uses, made, by";

pub type Memories<'a> = Vec<(&'a Memory, Tier, f64)>;
pub type Links<'a> = Vec<(&'a Link, f64)>;

struct Graph<'a> {
    memories: Memories<'a>,
    links: Links<'a>,
    /// The relation of each link, the way a query is compared with it.
    kinds: Vec<String>,
    /// For each memory: the link, the other end, and whether it leads there.
    around: Vec<Vec<(usize, usize, bool)>>,
    today: i64,
}

/// What each variable stands for so far.
type Bound = Vec<Option<Value>>;

/// One thing to do on the way to a match.
enum Step<'q> {
    Start(Slot),
    Follow(Slot, &'q Hop),
    /// The path is complete.
    Name(&'q Pattern),
}

/// A way to go through some patterns, with what to check after each step.
struct Plan<'q> {
    steps: Vec<Step<'q>>,
    /// Checked before the first step, and then after each.
    checks: Vec<Vec<&'q Expression>>,
    /// Steps from different MATCH clauses may use the same link.
    clauses: Vec<usize>,
}

pub fn run(text: &str, memories: Memories, links: Links, now: Millis) -> Result<Table> {
    let mut query = parse(text)?;
    let place: HashMap<_, _> = memories
        .iter()
        .enumerate()
        .map(|(i, (m, ..))| (m.id, i))
        .collect();
    let mut around = vec![Vec::new(); memories.len()];
    for (i, (link, _)) in links.iter().enumerate() {
        let (from, to) = (place[&link.from], place[&link.to]);
        around[from].push((i, to, true));
        around[to].push((i, from, false));
    }
    let graph = Graph {
        kinds: links.iter().map(|(l, _)| plain(&l.relation)).collect(),
        memories,
        links,
        around,
        today: now.div_euclid(DAY),
    };
    let known: BTreeSet<Slot> = query.patterns.iter().flat_map(|(_, p)| p.slots()).collect();
    check(&query, &known)?;
    start_from_what_is_given(&mut query);

    let conditions: Vec<&Expression> = query.conditions.iter().collect();
    let patterns: Vec<(usize, &Pattern)> = query.patterns.iter().map(|(n, p)| (*n, p)).collect();
    let plan = plan(&patterns, &conditions, &BTreeSet::new(), &known);
    let mut search = Search {
        graph: &graph,
        work: 0,
    };
    let mut found: Vec<Bound> = Vec::new();
    let mut bound = vec![None; query.names.len()];
    search.go(&plan, 0, &mut bound, &mut Trail::default(), &mut |bound| {
        if found.len() * bound.len() >= KEPT {
            return too_much();
        }
        found.push(bound.clone());
        Ok(true)
    })?;
    search.table(&query, found)
}

fn too_much<T>() -> Result<T> {
    invalid(
        "that is too much to go through; start from one memory, as in (a {id: 'm42'}), name the \
         relation, or follow fewer links",
    )
}

/// Turns down what would go wrong later, or would quietly find nothing.
fn check(query: &Query, known: &BTreeSet<Slot>) -> Result<()> {
    let mut problem = None;
    let mut look = |e: &Expression, inside: &BTreeSet<Slot>, shown: bool| {
        if let Expression::Variable(slot) | Expression::Property(slot, _) = e
            && !known.contains(slot)
            && !inside.contains(slot)
        {
            let name = &query.names[*slot];
            problem.get_or_insert(format!(
                "{name} isn't in any MATCH; if it is text, put it in quotes: '{name}'"
            ));
        }
        if let Expression::Property(_, name) = e
            && shown
            && ["body", "text", "content"].contains(&name.to_lowercase().as_str())
        {
            problem.get_or_insert(
                "a query doesn't return the body; return m.id and open the memory, which is also \
                 what keeps it strong. WHERE m.body CONTAINS 'word' does work"
                    .into(),
            );
        }
    };
    for condition in &query.conditions {
        // Variables in EXISTS may be its own.
        let mut inside = BTreeSet::new();
        let mut totals = false;
        condition.walk(&mut |e| match e {
            Expression::Exists(patterns, _) => {
                inside.extend(patterns.iter().flat_map(Pattern::slots));
            }
            Expression::Total(..) => totals = true,
            _ => {}
        });
        if totals {
            return invalid(
                "a total can't be in WHERE; return it, and sort by it with ORDER BY ... DESC",
            );
        }
        condition.walk(&mut |e| look(e, &inside, false));
    }
    let columns = query.columns.iter().map(|c| &c.value);
    for e in columns.chain(query.order.iter().map(|o| &o.by)) {
        e.walk(&mut |e| look(e, &BTreeSet::new(), true));
    }
    problem.map_or(Ok(()), invalid)
}

/// Follows a pattern from its end if that is one memory and its start isn't.
fn start_from_what_is_given(query: &mut Query) {
    let is_given = |slot: Slot| {
        query.conditions.iter().any(|condition| {
            let Expression::Two(Op::Equal | Op::In, a, b) = condition else {
                return false;
            };
            let is_id = |e: &Expression| match e {
                Expression::Property(of, name) => *of == slot && name.eq_ignore_ascii_case("id"),
                Expression::Call(name, of) => name == "id" && of[0] == Expression::Variable(slot),
                _ => false,
            };
            is_id(a) || is_id(b)
        })
    };
    let mut met: BTreeSet<Slot> = BTreeSet::new();
    let given: Vec<bool> = (0..query.names.len()).map(is_given).collect();
    // One that starts from a given memory goes first, if that changes nothing.
    query
        .patterns
        .sort_by_key(|(_, pattern)| !(given[pattern.start] || given[pattern.end()]));
    for (_, pattern) in &mut query.patterns {
        let good = |slot: Slot| given[slot] || met.contains(&slot);
        if !good(pattern.start) && good(pattern.end()) {
            pattern.reverse();
        }
        met.extend(pattern.slots());
    }
}

fn plan<'q>(
    patterns: &[(usize, &'q Pattern)],
    conditions: &[&'q Expression],
    already: &BTreeSet<Slot>,
    outside: &BTreeSet<Slot>,
) -> Plan<'q> {
    let mut plan = Plan {
        steps: vec![],
        checks: vec![],
        clauses: vec![],
    };
    let mut known = already.clone();
    let mut left: Vec<(&Expression, BTreeSet<Slot>)> = Vec::new();
    for condition in conditions {
        // What is only in an EXISTS is found there.
        let mut needs = BTreeSet::new();
        condition.walk(&mut |e| match e {
            Expression::Variable(slot) | Expression::Property(slot, _) => {
                needs.insert(*slot);
            }
            Expression::Exists(patterns, _) => {
                needs.extend(patterns.iter().flat_map(Pattern::slots));
            }
            _ => {}
        });
        needs.retain(|slot| outside.contains(slot));
        left.push((condition, needs));
    }
    let mut ready = |known: &BTreeSet<Slot>| {
        let mut now = Vec::new();
        left.retain(|(condition, needs)| {
            let is_ready = needs.is_subset(known);
            if is_ready {
                now.push(*condition);
            }
            !is_ready
        });
        now
    };
    plan.checks.push(ready(&known));
    let mut add = |step: Step<'q>, clause: usize, slots: &[Slot]| {
        known.extend(slots);
        plan.steps.push(step);
        plan.clauses.push(clause);
        plan.checks.push(ready(&known));
    };
    for (clause, pattern) in patterns {
        add(Step::Start(pattern.start), *clause, &[pattern.start]);
        let mut from = pattern.start;
        for hop in &pattern.hops {
            add(Step::Follow(from, hop), *clause, &[hop.link, hop.to]);
            from = hop.to;
        }
        if let Some(path) = pattern.path {
            add(Step::Name(pattern), *clause, &[path]);
        }
    }
    plan
}

/// The links followed so far, each with the clause it was in and where it led.
/// `start` is where the current pattern began in it.
#[derive(Clone, Default)]
struct Trail {
    links: Vec<(usize, usize, usize)>,
    start: usize,
    from: usize,
}

struct Search<'a, 'g> {
    graph: &'g Graph<'a>,
    work: usize,
}

impl<'a> Search<'a, '_> {
    /// Carries out the steps from `at` on, and calls `emit` for each match,
    /// which says whether to go on. Returns false once it said no.
    fn go(
        &mut self,
        plan: &Plan,
        at: usize,
        bound: &mut Bound,
        trail: &mut Trail,
        emit: &mut dyn FnMut(&mut Bound) -> Result<bool>,
    ) -> Result<bool> {
        self.work += 1;
        if self.work > WORK {
            return too_much();
        }
        for condition in &plan.checks[at] {
            if self.value(condition, bound, &[])?.truth()? != Some(true) {
                return Ok(true);
            }
        }
        let Some(step) = plan.steps.get(at) else {
            return emit(bound);
        };
        match step {
            Step::Start(slot) => {
                let before = (trail.start, trail.from);
                trail.start = trail.links.len();
                let all = match bound[*slot] {
                    Some(Value::Memory(one)) => one..one + 1,
                    Some(_) => return not_a_memory(),
                    None => 0..self.graph.memories.len(),
                };
                let was = bound[*slot].clone();
                for one in all {
                    trail.from = one;
                    bound[*slot] = Some(Value::Memory(one));
                    if !self.go(plan, at + 1, bound, trail, emit)? {
                        return Ok(false);
                    }
                }
                bound[*slot] = was;
                (trail.start, trail.from) = before;
                Ok(true)
            }
            Step::Follow(from, hop) => {
                let Some(Value::Memory(from)) = bound[*from] else {
                    return not_a_memory();
                };
                let first = trail.links.len();
                self.follow(plan, at, hop, from, first, bound, trail, emit)
            }
            Step::Name(pattern) => {
                let Some(slot) = pattern.path else {
                    return Ok(true);
                };
                let steps = &trail.links[trail.start..];
                let mut path = (trail.from, Vec::new());
                if pattern.reversed {
                    let mut to = trail.from;
                    for (_, link, next) in steps {
                        path.1.insert(0, (*link, to));
                        to = *next;
                    }
                    path.0 = to;
                } else {
                    path.1 = steps.iter().map(|(_, link, to)| (*link, *to)).collect();
                }
                let was = bound[slot].replace(Value::Path(path.0, path.1));
                let more = self.go(plan, at + 1, bound, trail, emit)?;
                bound[slot] = was;
                Ok(more)
            }
        }
    }

    /// Follows one more link of a hop, or ends the hop here if it is long enough.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &mut self,
        plan: &Plan,
        at: usize,
        hop: &Hop,
        from: usize,
        first: usize,
        bound: &mut Bound,
        trail: &mut Trail,
        emit: &mut dyn FnMut(&mut Bound) -> Result<bool>,
    ) -> Result<bool> {
        let length = trail.links.len() - first;
        if length >= hop.least {
            let link = match hop.many {
                true => {
                    let links = trail.links[first..].iter().map(|l| Value::Link(l.1));
                    Value::List(links.collect())
                }
                false => Value::Link(trail.links[first].1),
            };
            let here = Value::Memory(from);
            let fits = |was: &Option<Value>, new: &Value| was.as_ref().is_none_or(|w| w == new);
            if fits(&bound[hop.to], &here) && fits(&bound[hop.link], &link) {
                let was = (bound[hop.to].clone(), bound[hop.link].clone());
                (bound[hop.to], bound[hop.link]) = (Some(here), Some(link));
                let more = self.go(plan, at + 1, bound, trail, emit)?;
                (bound[hop.to], bound[hop.link]) = was;
                if !more {
                    return Ok(false);
                }
            }
        }
        if length == hop.most {
            return Ok(true);
        }
        let clause = plan.clauses[at];
        for (link, other, leads_there) in &self.graph.around[from] {
            self.work += 1;
            let right_way = match hop.way {
                Way::Out => *leads_there,
                Way::In => !leads_there,
                Way::Either => true,
            };
            let is_stated = self.graph.links[*link].0.is_stated();
            let kind = &self.graph.kinds[*link];
            // Being opened together goes neither way, and says little. So it
            // only counts when it is asked for.
            let fits = match is_stated {
                true => right_way && (hop.kinds.is_empty() || hop.kinds.contains(kind)),
                false => hop.kinds.contains(kind),
            };
            let used = trail.links.iter().any(|l| (l.0, l.1) == (clause, *link));
            if !fits || used {
                continue;
            }
            trail.links.push((clause, *link, *other));
            let more = self.follow(plan, at, hop, *other, first, bound, trail, emit)?;
            trail.links.pop();
            if !more {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn exists(
        &mut self,
        patterns: &[Pattern],
        condition: Option<&Expression>,
        bound: &Bound,
    ) -> Result<bool> {
        let set = bound.iter().enumerate().filter(|(_, v)| v.is_some());
        let already: BTreeSet<Slot> = set.map(|(slot, _)| slot).collect();
        let mut patterns = patterns.to_vec();
        for pattern in &mut patterns {
            if !already.contains(&pattern.start) && already.contains(&pattern.end()) {
                pattern.reverse();
            }
        }
        let mut known = already.clone();
        known.extend(patterns.iter().flat_map(Pattern::slots));
        let conditions: Vec<&Expression> = condition.into_iter().collect();
        let patterns: Vec<(usize, &Pattern)> = patterns.iter().map(|p| (0, p)).collect();
        let plan = plan(&patterns, &conditions, &already, &known);
        let mut found = false;
        let mut stop = |_: &mut Bound| {
            found = true;
            Ok(false)
        };
        self.go(
            &plan,
            0,
            &mut bound.clone(),
            &mut Trail::default(),
            &mut stop,
        )?;
        Ok(found)
    }

    // Working out values.

    /// `group` holds the matches a total is over.
    fn value(&mut self, e: &Expression, bound: &Bound, group: &[Bound]) -> Result<Value> {
        Ok(match e {
            Expression::Value(value) => value.clone(),
            Expression::Variable(slot) => bound[*slot].clone().unwrap_or(Value::Null),
            Expression::Property(slot, name) => {
                let of = bound[*slot].clone().unwrap_or(Value::Null);
                let value = self.property(&of, name)?;
                if let Value::Text(text) = &value {
                    self.work += text.len() / TEXT;
                }
                value
            }
            Expression::List(all) => {
                let all = all.iter().map(|e| self.value(e, bound, group));
                Value::List(all.collect::<Result<_>>()?)
            }
            Expression::Not(e) => {
                let is = self.value(e, bound, group)?.truth()?;
                is.map_or(Value::Null, |is| Value::Truth(!is))
            }
            Expression::IsNull(e) => Value::Truth(self.value(e, bound, group)? == Value::Null),
            Expression::Two(op, a, b) => self.two(*op, a, b, bound, group)?,
            Expression::Call(name, of) => {
                let of = of.iter().map(|e| self.value(e, bound, group));
                let of = of.collect::<Result<Vec<_>>>()?;
                self.call(name, of)?
            }
            Expression::Total(total, distinct, of) => {
                let Some(of) = of else {
                    return Ok(Value::Whole(group.len() as i64));
                };
                let mut all = Vec::new();
                for bound in group {
                    let value = self.value(of, bound, &[])?;
                    self.work += 1;
                    if value != Value::Null && !(*distinct && all.contains(&value)) {
                        // Looking through a long list each time adds up.
                        self.work += if *distinct { all.len() / 8 } else { 0 };
                        all.push(value);
                    }
                    if self.work > WORK * 4 {
                        return too_much();
                    }
                }
                sum_up(*total, all)?
            }
            Expression::Exists(patterns, condition) => {
                Value::Truth(self.exists(patterns, condition.as_deref(), bound)?)
            }
        })
    }

    fn two(
        &mut self,
        op: Op,
        a: &Expression,
        b: &Expression,
        bound: &Bound,
        group: &[Bound],
    ) -> Result<Value> {
        let truth = |is: Option<bool>| is.map_or(Value::Null, Value::Truth);
        let a = self.value(a, bound, group)?;
        // What decides it already saves working out the other side.
        match (op, &a) {
            (Op::And, Value::Truth(false)) => return Ok(a),
            (Op::Or, Value::Truth(true)) => return Ok(a),
            _ => {}
        }
        let b = self.value(b, bound, group)?;
        Ok(match op {
            Op::And => match (a.truth()?, b.truth()?) {
                (Some(false), _) | (_, Some(false)) => Value::Truth(false),
                (Some(true), Some(true)) => Value::Truth(true),
                _ => Value::Null,
            },
            Op::Or => match (a.truth()?, b.truth()?) {
                (Some(true), _) | (_, Some(true)) => Value::Truth(true),
                (Some(false), Some(false)) => Value::Truth(false),
                _ => Value::Null,
            },
            Op::Xor => match (a.truth()?, b.truth()?) {
                (Some(a), Some(b)) => Value::Truth(a != b),
                _ => Value::Null,
            },
            Op::Equal => truth(a.equals(&b)?),
            Op::Unequal => truth(a.equals(&b)?.map(|is| !is)),
            Op::Less => truth(a.compare(&b)?.map(|o| o.is_lt())),
            Op::LessOrEqual => truth(a.compare(&b)?.map(|o| o.is_le())),
            Op::More => truth(a.compare(&b)?.map(|o| o.is_gt())),
            Op::MoreOrEqual => truth(a.compare(&b)?.map(|o| o.is_ge())),
            Op::Contains | Op::StartsWith | Op::EndsWith => match (&a, &b) {
                (Value::Null, _) | (_, Value::Null) => Value::Null,
                (Value::Text(a), Value::Text(b)) => Value::Truth(match op {
                    Op::Contains => a.contains(b.as_str()),
                    Op::StartsWith => a.starts_with(b.as_str()),
                    _ => a.ends_with(b.as_str()),
                }),
                (Value::List(_), _) => {
                    return invalid("to look in a list, write 'word' IN m.keywords");
                }
                _ => return invalid("CONTAINS, STARTS WITH and ENDS WITH are for text"),
            },
            Op::In => match b {
                Value::Null => Value::Null,
                Value::List(all) => {
                    let mut is = Some(false);
                    for one in &all {
                        match a.equals(one)? {
                            Some(true) => return Ok(Value::Truth(true)),
                            None => is = None,
                            _ => {}
                        }
                    }
                    truth(is)
                }
                _ => return invalid("IN takes a list, such as ['hot', 'warm'] or m.keywords"),
            },
            Op::Plus => a.plus(&b, false)?,
            Op::Minus => a.plus(&b, true)?,
            Op::Times | Op::Over | Op::Rest => match (&a, &b) {
                (Value::Null, _) | (_, Value::Null) => Value::Null,
                (Value::Whole(a), Value::Whole(b)) if op == Op::Times => {
                    Value::Whole(a.saturating_mul(*b))
                }
                _ => match (a.number(), b.number()) {
                    (Some(_), Some(0.0)) if op != Op::Times => {
                        return invalid("that divides by zero");
                    }
                    (Some(a), Some(b)) => Value::Broken(match op {
                        Op::Times => a * b,
                        Op::Over => a / b,
                        _ => a % b,
                    }),
                    _ => return invalid("only numbers can be multiplied and divided"),
                },
            },
        })
    }

    fn property(&self, of: &Value, name: &str) -> Result<Value> {
        let text = |text: &str| Value::Text(text.to_owned());
        let maybe = |t: &Option<String>| t.as_deref().map_or(Value::Null, text);
        let day = |at: Millis| Value::Day(at.div_euclid(DAY));
        let name = name.to_lowercase();
        match of {
            Value::Null => Ok(Value::Null),
            Value::Memory(i) => {
                let (m, tier, strength) = &self.graph.memories[*i];
                Ok(match name.as_str() {
                    "id" => Value::Text(m.id.to_string()),
                    "summary" | "title" | "name" => text(&m.summary),
                    "body" | "text" | "content" => text(&m.body),
                    "source" => text(&m.source),
                    "keywords" => Value::List(m.keywords.iter().map(|k| text(k)).collect()),
                    "tier" => Value::Text(tier.to_string()),
                    "strength" => Value::Broken(*strength),
                    "opens" => Value::Whole(m.uses.len() as i64 - 1),
                    "pinned" => Value::Truth(m.pinned),
                    "unsettled" => Value::Truth(!m.apart.is_empty()),
                    "learned" | "date" => a_day(&m.date).unwrap_or(Value::Null),
                    "saved" | "created" => day(m.uses[0].at),
                    "corrected" | "updated" => {
                        let last = m.history.last();
                        last.map_or(Value::Null, |old| day(old.corrected_at))
                    }
                    "reviewed" | "last_reviewed" | "last_review" | "lastreviewed" => {
                        let last = m.last_review.as_ref();
                        last.map_or(Value::Null, |review| day(review.at))
                    }
                    "opened" | "last_opened" | "lastopened" => {
                        m.uses[1..].last().map_or(Value::Null, |used| day(used.at))
                    }
                    "by" => maybe(&m.saved_by().by),
                    "model" => maybe(&m.saved_by().model),
                    _ => {
                        return invalid(format!(
                            "a memory has no {name}; it has {MEMORY_PROPERTIES}"
                        ));
                    }
                })
            }
            Value::Link(i) => {
                let (link, strength) = &self.graph.links[*i];
                Ok(match name.as_str() {
                    "relation" | "type" => text(&link.relation),
                    "strength" => Value::Broken(*strength),
                    "uses" => Value::Whole(link.times_used().len() as i64),
                    "made" | "date" | "saved" | "created" => day(link.uses[0].at),
                    "by" => maybe(&link.made_by().by),
                    _ => {
                        return invalid(format!("a link has no {name}; it has {LINK_PROPERTIES}"));
                    }
                })
            }
            Value::List(_) => invalid(
                "that stands for a list of links, because of the *; name the path instead, as in \
                 MATCH p = (a)-[*1..3]->(b), and return p or length(p)",
            ),
            Value::Path(..) => invalid("a path has no properties; use length(p) or nodes(p)"),
            _ => invalid(format!("only a memory or a link has a {name}")),
        }
    }

    fn call(&self, name: &str, mut of: Vec<Value>) -> Result<Value> {
        if name == "coalesce" {
            let first = of.into_iter().find(|value| *value != Value::Null);
            return Ok(first.unwrap_or(Value::Null));
        }
        let Some(first) = (!of.is_empty()).then(|| of.remove(0)) else {
            return Ok(Value::Day(self.graph.today));
        };
        if first == Value::Null {
            return Ok(Value::Null);
        }
        let count = |n: usize| Value::Whole(n as i64);
        Ok(match (name, first) {
            ("id", memory @ Value::Memory(_)) => self.property(&memory, "id")?,
            ("type", link @ Value::Link(_)) => self.property(&link, "relation")?,
            ("size" | "length", Value::Path(_, steps)) => count(steps.len()),
            ("size" | "length", Value::List(all)) => count(all.len()),
            ("size" | "length", Value::Text(text)) => count(text.chars().count()),
            ("nodes", Value::Path(from, steps)) => {
                let all = [from].into_iter().chain(steps.into_iter().map(|s| s.1));
                Value::List(all.map(Value::Memory).collect())
            }
            ("tolower", Value::Text(text)) => Value::Text(text.to_lowercase()),
            ("toupper", Value::Text(text)) => Value::Text(text.to_uppercase()),
            ("abs", Value::Whole(n)) => Value::Whole(n.saturating_abs()),
            ("abs", Value::Broken(n)) => Value::Broken(n.abs()),
            ("round", n @ (Value::Whole(_) | Value::Broken(_))) => {
                let places = of.first().and_then(Value::number).unwrap_or(0.0);
                let scale = 10f64.powf(places.clamp(0.0, 9.0).trunc());
                Value::Broken((n.number().unwrap_or(0.0) * scale).round() / scale)
            }
            ("date", day @ Value::Day(_)) => day,
            ("date", Value::Text(text)) => a_day(&text)?,
            ("duration", Value::Text(text)) => duration(&text)?,
            _ => return invalid(format!("{name}() doesn't work on that")),
        })
    }

    // The answer.

    fn table(&mut self, query: &Query, found: Vec<Bound>) -> Result<Table> {
        let has_total = query.columns.iter().any(|c| c.value.has_total())
            || query.order.iter().any(|o| o.by.has_total());
        // Each row with one of its matches, and all of them if it has totals.
        let mut rows: Vec<(Vec<Value>, Vec<Bound>)> = Vec::new();
        if has_total {
            let keys: Vec<&Expression> = query
                .columns
                .iter()
                .map(|c| &c.value)
                .filter(|e| !e.has_total())
                .collect();
            let mut groups: Vec<Vec<Bound>> = Vec::new();
            let mut place: HashMap<String, usize> = HashMap::new();
            for bound in found {
                let key = keys.iter().map(|e| self.value(e, &bound, &[]));
                let key = format!("{:?}", key.collect::<Result<Vec<_>>>()?);
                let new = groups.len();
                let i = *place.entry(key).or_insert(new);
                if i == new {
                    groups.push(Vec::new());
                }
                groups[i].push(bound);
            }
            // A total over nothing is still a total.
            if groups.is_empty() && keys.is_empty() {
                groups.push(Vec::new());
            }
            let nothing = vec![None; query.names.len()];
            for group in groups {
                let one = group.first().unwrap_or(&nothing).clone();
                let columns = query.columns.iter();
                let row = columns.map(|c| self.value(&c.value, &one, &group));
                rows.push((row.collect::<Result<_>>()?, group));
            }
        } else {
            let mut seen = BTreeSet::new();
            for bound in found {
                let row = query.columns.iter();
                let row = row.map(|c| self.value(&c.value, &bound, &[]));
                let row = row.collect::<Result<Vec<_>>>()?;
                if !query.distinct || seen.insert(format!("{row:?}")) {
                    rows.push((row, vec![bound]));
                }
            }
        }
        if !query.order.is_empty() {
            let nothing = vec![None; query.names.len()];
            let mut keyed = Vec::with_capacity(rows.len());
            for (row, group) in rows {
                let one = group.first().unwrap_or(&nothing);
                let by = query.order.iter();
                let by = by.map(|o| self.value(&o.by, one, &group));
                keyed.push((by.collect::<Result<Vec<_>>>()?, (row, vec![])));
            }
            keyed.sort_by(|(a, _), (b, _)| {
                let each = query.order.iter().zip(a.iter().zip(b));
                each.map(|(order, (a, b))| match order.down {
                    true => b.place(a),
                    false => a.place(b),
                })
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
            });
            rows = keyed.into_iter().map(|(_, row)| row).collect();
        }
        let left = rows.len().saturating_sub(query.skip);
        let limit = query.limit.unwrap_or(SHOWN).min(SHOWN_MOST);
        let shown = rows.into_iter().skip(query.skip).take(limit);
        let rows: Vec<Vec<String>> = shown
            .map(|(row, _)| row.iter().map(|value| self.cell(value)).collect())
            .collect();
        let mut notes = Vec::new();
        let asked = query.limit.is_some_and(|limit| limit <= SHOWN_MOST);
        if rows.len() < left && !asked {
            let more = left - rows.len();
            notes.push(format!(
                "{more} more rows. Sort with ORDER BY to see the ones that matter, or set LIMIT, \
                 up to {SHOWN_MOST}."
            ));
        }
        if query.cut_paths {
            notes.push(format!("Paths were followed for up to {HOPS} links."));
        }
        if rows.is_empty() {
            notes.extend(self.why_nothing(query));
        }
        Ok(Table {
            columns: query.columns.iter().map(|c| c.name.clone()).collect(),
            rows,
            found: left + query.skip,
            notes,
        })
    }

    /// The likeliest mistake is a relation that isn't used here.
    fn why_nothing(&self, query: &Query) -> Option<String> {
        let mut asked: Vec<&String> = Vec::new();
        for (_, pattern) in &query.patterns {
            asked.extend(pattern.hops.iter().flat_map(|hop| &hop.kinds));
        }
        let missing = asked
            .into_iter()
            .find(|kind| !self.graph.kinds.contains(kind))?;
        let known: BTreeSet<&str> = self
            .graph
            .links
            .iter()
            .map(|(link, _)| link.relation.as_str())
            .collect();
        let known: Vec<&str> = known.into_iter().take(30).collect();
        Some(match known.is_empty() {
            true => "Nothing is linked here yet.".into(),
            false => format!(
                "No link here reads \"{missing}\". The relations in use are: {}.",
                known.join(", ")
            ),
        })
    }

    fn cell(&self, value: &Value) -> String {
        let text = match value {
            Value::Null => "null".into(),
            Value::Truth(is) => is.to_string(),
            Value::Whole(n) => n.to_string(),
            Value::Broken(n) => format!("{n:.2}"),
            Value::Text(text) => text.clone(),
            Value::Day(day) => write_day(*day),
            Value::Days(days) => format!("{days} days"),
            Value::List(all) => {
                let all: Vec<String> = all.iter().map(|value| self.cell(value)).collect();
                format!("[{}]", all.join(", "))
            }
            Value::Memory(i) => {
                let (m, ..) = &self.graph.memories[*i];
                format!("{}: {}", m.id, m.summary)
            }
            Value::Link(i) => {
                let (link, _) = &self.graph.links[*i];
                format!("{} {} {}", link.from, link.relation, link.to)
            }
            Value::Path(from, steps) => {
                let mut text = self.graph.memories[*from].0.id.to_string();
                for (link, _) in steps {
                    let separator = if text.contains(' ') { ", " } else { ": " };
                    text.push_str(separator);
                    text.push_str(&self.cell(&Value::Link(*link)));
                }
                text
            }
        };
        let text = text.replace(char::is_control, " ");
        match text.char_indices().nth(CELL) {
            Some((end, _)) => format!("{}...", &text[..end]),
            None => text,
        }
    }
}

fn not_a_memory<T>() -> Result<T> {
    invalid("one name can't stand for both a memory and a link")
}

fn sum_up(total: Total, all: Vec<Value>) -> Result<Value> {
    let numbers = || -> Result<Vec<f64>> {
        let number = |v: &Value| match v.number() {
            Some(n) => Ok(n),
            None => invalid("sum and avg are for numbers, such as m.strength"),
        };
        all.iter().map(number).collect()
    };
    Ok(match total {
        Total::Count => Value::Whole(all.len() as i64),
        Total::Sum if all.iter().all(|v| matches!(v, Value::Whole(_))) => {
            Value::Whole(numbers()?.iter().sum::<f64>() as i64)
        }
        Total::Sum => Value::Broken(numbers()?.iter().sum()),
        Total::Average if all.is_empty() => Value::Null,
        Total::Average => Value::Broken(numbers()?.iter().sum::<f64>() / all.len() as f64),
        Total::Least => all.into_iter().min_by(Value::place).unwrap_or(Value::Null),
        Total::Most => all.into_iter().max_by(Value::place).unwrap_or(Value::Null),
        Total::Collect => Value::List(all),
    })
}
