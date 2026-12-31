//! What a query works with, and how two of them compare.

use crate::Result;
use crate::error::invalid;
use crate::time::{DAY, date, day_start};
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Truth(bool),
    Whole(i64),
    Broken(f64),
    Text(String),
    /// A day, counted from 1970.
    Day(i64),
    /// A length of time.
    Days(i64),
    List(Vec<Value>),
    /// A memory or a link, by its place in what is searched.
    Memory(usize),
    Link(usize),
    /// Where it starts, then each link and the memory it leads to.
    Path(usize, Vec<(usize, usize)>),
}

impl Value {
    pub fn number(&self) -> Option<f64> {
        match self {
            Value::Whole(n) => Some(*n as f64),
            Value::Broken(n) => Some(*n),
            _ => None,
        }
    }

    pub fn truth(&self) -> Result<Option<bool>> {
        match self {
            Value::Truth(is) => Ok(Some(*is)),
            Value::Null => Ok(None),
            _ => invalid("a condition has to be true or false, such as m.strength > 1"),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Value::Null => "nothing",
            Value::Truth(_) => "true or false",
            Value::Whole(_) | Value::Broken(_) => "a number",
            Value::Text(_) => "text",
            Value::Day(_) => "a date",
            Value::Days(_) => "a duration",
            Value::List(_) => "a list",
            Value::Memory(_) => "a memory",
            Value::Link(_) => "a link",
            Value::Path(..) => "a path",
        }
    }

    pub fn equals(&self, other: &Value) -> Result<Option<bool>> {
        if *self == Value::Null || *other == Value::Null {
            return Ok(None);
        }
        if let (Value::List(a), Value::List(b)) = (self, other) {
            return Ok(Some(a == b));
        }
        let same_kind = self.kind() == other.kind();
        match self.compare(other) {
            Ok(order) => Ok(order.map(|o| o == Ordering::Equal)),
            Err(_) if same_kind => Ok(Some(self == other)),
            Err(e) => Err(e),
        }
    }

    /// Comparing two different kinds is a mistake worth hearing about, where
    /// Cypher would quietly find nothing.
    pub fn compare(&self, other: &Value) -> Result<Option<Ordering>> {
        Ok(match (self, other) {
            (Value::Null, _) | (_, Value::Null) => None,
            (Value::Text(a), Value::Text(b)) => Some(a.cmp(b)),
            (Value::Truth(a), Value::Truth(b)) => Some(a.cmp(b)),
            (Value::Day(a), Value::Day(b)) | (Value::Days(a), Value::Days(b)) => Some(a.cmp(b)),
            (Value::Day(a), Value::Text(b)) => Some(a.cmp(&day(b)?)),
            (Value::Text(a), Value::Day(b)) => Some(day(a)?.cmp(b)),
            _ => match (self.number(), other.number()) {
                (Some(a), Some(b)) => Some(a.total_cmp(&b)),
                _ => {
                    return invalid(format!(
                        "{} can't be compared with {}",
                        self.kind(),
                        other.kind()
                    ));
                }
            },
        })
    }

    /// For sorting, where everything needs a place. Nulls go last.
    pub fn place(&self, other: &Value) -> Ordering {
        match (self, other) {
            (Value::Null, Value::Null) => Ordering::Equal,
            (Value::Null, _) => Ordering::Greater,
            (_, Value::Null) => Ordering::Less,
            (Value::Memory(a), Value::Memory(b)) | (Value::Link(a), Value::Link(b)) => a.cmp(b),
            _ => match self.compare(other) {
                Ok(Some(order)) => order,
                _ => self.kind().cmp(other.kind()),
            },
        }
    }

    pub fn plus(&self, other: &Value, minus: bool) -> Result<Value> {
        let sign = if minus { -1 } else { 1 };
        Ok(match (self, other) {
            (Value::Null, _) | (_, Value::Null) => Value::Null,
            (Value::Whole(a), Value::Whole(b)) => Value::Whole(a.saturating_add(b * sign)),
            (Value::Day(a), Value::Days(b)) => Value::Day(a + b * sign),
            (Value::Days(a), Value::Days(b)) => Value::Days(a + b * sign),
            (Value::Day(a), Value::Day(b)) if minus => Value::Days(a - b),
            (Value::Text(a), Value::Text(b)) if !minus => Value::Text(format!("{a}{b}")),
            _ => match (self.number(), other.number()) {
                (Some(a), Some(b)) => Value::Broken(a + b * f64::from(sign as i32)),
                _ => {
                    let word = if minus { "taken from" } else { "added to" };
                    return invalid(format!(
                        "{} can't be {word} {}{}",
                        other.kind(),
                        self.kind(),
                        match self {
                            Value::Day(_) =>
                                "; use a duration, as in date() - duration({days: 30})",
                            _ => "",
                        }
                    ));
                }
            },
        })
    }
}

fn day(text: &str) -> Result<i64> {
    // The time of day in a longer one doesn't matter here.
    match text.get(..10).and_then(day_start) {
        Some(at) => Ok(at / DAY),
        None => invalid(format!(
            "\"{text}\" is not a date; write it as '2026-12-27'"
        )),
    }
}

pub fn a_day(text: &str) -> Result<Value> {
    day(text).map(Value::Day)
}

pub fn days(unit: &str, count: i64) -> Result<i64> {
    let each = match unit.to_lowercase().as_str() {
        "days" => 1,
        "weeks" => 7,
        "months" => 30,
        "years" => 365,
        _ => return invalid("a duration is in days, weeks, months or years"),
    };
    Ok(count.min(1_000_000) * each)
}

/// Reads `P30D` and the like.
pub fn duration(text: &str) -> Result<Value> {
    let wrong = || invalid("write a duration as duration({days: 30}) or duration('P30D')");
    let Some(mut rest) = text.strip_prefix('P').filter(|rest| !rest.is_empty()) else {
        return wrong();
    };
    let mut total = 0;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let unit = match rest[digits..].chars().next() {
            Some('D') => "days",
            Some('W') => "weeks",
            Some('M') => "months",
            Some('Y') => "years",
            _ => return wrong(),
        };
        let Ok(count) = rest[..digits].parse() else {
            return wrong();
        };
        total += days(unit, count)?;
        rest = &rest[digits + 1..];
    }
    Ok(Value::Days(total))
}

pub fn write_day(day: i64) -> String {
    date(day.saturating_mul(DAY))
}
