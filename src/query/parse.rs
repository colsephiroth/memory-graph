//! Reads the part of Cypher that is supported. Anything else gets an answer
//! that says what to write instead, since Claude can then put it right itself.

use super::value::Value;
use crate::error::invalid;
use crate::{Error, Result};

/// The longest path a query may follow.
pub const HOPS: usize = 6;

/// How many words and signs a query may have. Far more than a real one needs,
/// and few enough that nothing in it can be nested too deeply.
const LONGEST: usize = 400;

const FUNCTIONS: &str = "id, type, size, length, nodes, toLower, toUpper, coalesce, round, abs, \
                         date, duration, count, collect, sum, avg, min, max";

/// Which variable, by its place in `Query::names`.
pub type Slot = usize;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    Out,
    In,
    Either,
}

impl Way {
    fn back(self) -> Self {
        match self {
            Way::Out => Way::In,
            Way::In => Way::Out,
            Way::Either => Way::Either,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub link: Slot,
    /// Any stated link if there are none.
    pub kinds: Vec<String>,
    pub way: Way,
    pub least: usize,
    pub most: usize,
    /// It was written with a `*`, so its variable stands for a list.
    pub many: bool,
    pub to: Slot,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    /// Set by `p = (a)-->(b)`.
    pub path: Option<Slot>,
    pub start: Slot,
    pub hops: Vec<Hop>,
    /// It is followed from its end, because that is where a memory is given.
    pub reversed: bool,
}

impl Pattern {
    pub fn end(&self) -> Slot {
        self.hops.last().map_or(self.start, |hop| hop.to)
    }

    pub fn reverse(&mut self) {
        let mut start = self.start;
        for hop in &mut self.hops {
            hop.way = hop.way.back();
            std::mem::swap(&mut start, &mut hop.to);
        }
        self.start = start;
        self.hops.reverse();
        self.reversed = !self.reversed;
    }

    pub fn slots(&self) -> Vec<Slot> {
        let hops = self.hops.iter().flat_map(|hop| [hop.link, hop.to]);
        hops.chain([self.start]).chain(self.path).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Equal,
    Unequal,
    Less,
    LessOrEqual,
    More,
    MoreOrEqual,
    Contains,
    StartsWith,
    EndsWith,
    In,
    Plus,
    Minus,
    Times,
    Over,
    Rest,
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Total {
    Count,
    Collect,
    Sum,
    Average,
    Least,
    Most,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expression {
    Value(Value),
    Variable(Slot),
    Property(Slot, String),
    List(Vec<Expression>),
    Not(Box<Expression>),
    IsNull(Box<Expression>),
    Two(Op, Box<Expression>, Box<Expression>),
    Call(String, Vec<Expression>),
    /// Over all rows of a group. Without an expression it counts the rows.
    Total(Total, bool, Option<Box<Expression>>),
    /// Whether there is a match at all.
    Exists(Vec<Pattern>, Option<Box<Expression>>),
}

impl Expression {
    /// Calls `visit` on this and everything in it.
    pub fn walk(&self, visit: &mut impl FnMut(&Expression)) {
        visit(self);
        match self {
            Self::Value(_) | Self::Variable(_) | Self::Property(..) => {}
            Self::List(all) | Self::Call(_, all) => all.iter().for_each(|e| e.walk(visit)),
            Self::Not(e) | Self::IsNull(e) => e.walk(visit),
            Self::Two(_, a, b) => {
                a.walk(visit);
                b.walk(visit);
            }
            Self::Total(_, _, e) | Self::Exists(_, e) => {
                if let Some(e) = e {
                    e.walk(visit);
                }
            }
        }
    }

    pub fn has_total(&self) -> bool {
        let mut found = false;
        self.walk(&mut |e| found |= matches!(e, Self::Total(..)));
        found
    }

    /// Splits `a AND b AND c` into its parts.
    pub fn parts(self) -> Vec<Expression> {
        match self {
            Self::Two(Op::And, a, b) => {
                let mut parts = a.parts();
                parts.extend(b.parts());
                parts
            }
            other => vec![other],
        }
    }
}

#[derive(Debug)]
pub struct Column {
    pub name: String,
    pub value: Expression,
}

#[derive(Debug)]
pub struct Order {
    pub by: Expression,
    pub down: bool,
}

#[derive(Debug)]
pub struct Query {
    /// The variables. One that wasn't given a name has an empty one.
    pub names: Vec<String>,
    /// Each with the number of the MATCH it is in.
    pub patterns: Vec<(usize, Pattern)>,
    /// All of these have to be true.
    pub conditions: Vec<Expression>,
    pub distinct: bool,
    pub columns: Vec<Column>,
    pub order: Vec<Order>,
    pub skip: usize,
    pub limit: Option<usize>,
    /// A `*` without an end was followed as far as paths may go.
    pub cut_paths: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// A name, and whether it stood in backticks.
    Word(String, bool),
    Text(String),
    Whole(i64),
    Broken(f64),
    Sign(&'static str),
    End,
}

const SIGNS: [&str; 24] = [
    "<=", ">=", "<>", "=~", "!=", "..", "(", ")", "[", "]", "{", "}", ",", ":", ".", "|", "*", "+",
    "-", "/", "%", "<", ">", "=",
];

fn split(text: &str) -> Result<Vec<(Token, usize)>> {
    let mut tokens = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let from = at;
        let token = if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        } else if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        } else if c == ';' && rest[1..].trim().is_empty() {
            break;
        } else if c == '\'' || c == '"' || c == '`' {
            let (word, length) = quoted(rest, c)?;
            at += length;
            match c {
                '`' => Token::Word(word, true),
                _ => Token::Text(word),
            }
        } else if c.is_ascii_digit() {
            let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
            let mut length = digits(rest);
            let mut whole = true;
            // `1..3` is a range, not a fraction.
            if rest[length..].starts_with('.') && digits(&rest[length + 1..]) > 0 {
                length += 1 + digits(&rest[length + 1..]);
                whole = false;
            }
            at += length;
            let wrong = || Error::Invalid(format!("{} is too big a number", &rest[..length]));
            match whole {
                true => Token::Whole(rest[..length].parse().map_err(|_| wrong())?),
                false => Token::Broken(rest[..length].parse().map_err(|_| wrong())?),
            }
        } else if c.is_alphabetic() || c == '_' {
            let part = |c: &char| c.is_alphanumeric() || *c == '_';
            let word: String = rest.chars().take_while(part).collect();
            at += word.len();
            Token::Word(word, false)
        } else if c == '$' {
            return invalid("there are no parameters here; write the value itself, such as 'm42'");
        } else if let Some(sign) = SIGNS.iter().find(|sign| rest.starts_with(**sign)) {
            at += sign.len();
            Token::Sign(if *sign == "!=" { "<>" } else { sign })
        } else {
            return invalid(format!("\"{c}\" means nothing here"));
        };
        if tokens.len() == LONGEST {
            return invalid("the query is too long; split it into several");
        }
        tokens.push((token, from));
    }
    tokens.push((Token::End, text.len()));
    Ok(tokens)
}

/// The text up to the closing mark, and how much of `rest` that took.
fn quoted(rest: &str, mark: char) -> Result<(String, usize)> {
    let mut text = String::new();
    let mut chars = rest.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        if c == mark {
            return Ok((text, at + 1));
        }
        match (c, mark) {
            ('\\', '\'' | '"') => match chars.next() {
                Some((_, 'n')) => text.push('\n'),
                Some((_, 't')) => text.push('\t'),
                Some((_, other)) => text.push(other),
                None => break,
            },
            _ => text.push(c),
        }
    }
    invalid(format!("a {mark} is never closed"))
}

/// What to write in place of a clause that isn't supported.
fn instead(word: &str) -> Option<&'static str> {
    Some(match word.to_uppercase().as_str() {
        "CREATE" | "MERGE" | "SET" | "DELETE" | "DETACH" | "REMOVE" | "FOREACH" | "LOAD" => {
            "a query only reads; use save, link, correct or review to change something"
        }
        "OPTIONAL" => {
            "OPTIONAL MATCH isn't supported; run a second query, or find what has no such link \
             with WHERE NOT (a)-[:DEPENDS_ON]->()"
        }
        "WITH" => {
            "WITH isn't supported; count and collect in RETURN already group by the other columns, \
             and what that can't do takes a second query"
        }
        "UNWIND" => "UNWIND isn't supported; use WHERE x IN ['a', 'b']",
        "UNION" => "UNION isn't supported; join the conditions with OR, or run a second query",
        "CALL" | "YIELD" => {
            "CALL isn't supported; to search by words, use scan, or WHERE m.summary CONTAINS 'word'"
        }
        "CASE" => "CASE isn't supported; return the columns it would choose from",
        "SHORTESTPATH" | "ALLSHORTESTPATHS" => {
            "shortestPath isn't supported; write MATCH p = (a)-[*1..4]-(b) ... RETURN p ORDER BY \
             length(p) LIMIT 1"
        }
        "ANY" | "ALL" | "NONE" | "SINGLE" | "REDUCE" => {
            "lists can't be gone through; use 'word' IN m.keywords, or EXISTS { (a)-->(b) WHERE ... }"
        }
        _ => return None,
    })
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<(Token, usize)>,
    at: usize,
    names: Vec<String>,
    /// Values given in braces in a pattern, as in `(m {tier: 'hot'})`.
    given: Vec<Expression>,
    cut_paths: bool,
}

pub fn parse(text: &str) -> Result<Query> {
    let mut parser = Parser {
        text,
        tokens: split(text)?,
        at: 0,
        names: vec![],
        given: vec![],
        cut_paths: false,
    };
    parser.query()
}

impl Parser<'_> {
    fn query(&mut self) -> Result<Query> {
        let mut patterns = Vec::new();
        let mut conditions = Vec::new();
        let mut clause = 0;
        while self.word("MATCH") {
            loop {
                patterns.push((clause, self.pattern()?));
                if !self.sign(",") {
                    break;
                }
            }
            if self.word("WHERE") {
                conditions.extend(self.expression()?.parts());
            }
            clause += 1;
        }
        if patterns.is_empty() {
            return self.expected("MATCH, as in MATCH (m) WHERE m.tier = 'hot' RETURN m");
        }
        conditions.append(&mut self.given);
        if !self.word("RETURN") {
            return self.expected("RETURN");
        }
        let distinct = self.word("DISTINCT");
        let columns = self.columns(&patterns)?;
        let mut order = Vec::new();
        if self.word("ORDER") {
            if !self.word("BY") {
                return self.expected("BY");
            }
            loop {
                let by = self.ordering(&columns)?;
                let down = self.word("DESC") || self.word("DESCENDING");
                if !down && !self.word("ASC") {
                    self.word("ASCENDING");
                }
                order.push(Order { by, down });
                if !self.sign(",") {
                    break;
                }
            }
        }
        let skip = match self.word("SKIP") || self.word("OFFSET") {
            true => self.whole()?,
            false => 0,
        };
        let limit = match self.word("LIMIT") {
            true => Some(self.whole()?),
            false => None,
        };
        if *self.next() != Token::End {
            return self.expected("the end");
        }
        Ok(Query {
            names: std::mem::take(&mut self.names),
            patterns,
            conditions,
            distinct,
            columns,
            order,
            skip,
            limit,
            cut_paths: self.cut_paths,
        })
    }

    fn columns(&mut self, patterns: &[(usize, Pattern)]) -> Result<Vec<Column>> {
        if self.sign("*") {
            let mut slots: Vec<Slot> = patterns.iter().flat_map(|(_, p)| p.slots()).collect();
            slots.sort_unstable();
            slots.dedup();
            slots.retain(|slot| !self.names[*slot].is_empty());
            let column = |slot: Slot| Column {
                name: self.names[slot].clone(),
                value: Expression::Variable(slot),
            };
            return Ok(slots.into_iter().map(column).collect());
        }
        let mut columns = Vec::new();
        loop {
            let from = self.tokens[self.at].1;
            let value = self.expression()?;
            let written = self.text[from..self.tokens[self.at].1].trim().to_owned();
            let name = match self.word("AS") {
                true => self.name()?,
                false => written,
            };
            columns.push(Column { name, value });
            if !self.sign(",") {
                return Ok(columns);
            }
        }
    }

    /// `ORDER BY` can use the name a column was given.
    fn ordering(&mut self, columns: &[Column]) -> Result<Expression> {
        if let Token::Word(name, _) = self.next()
            && let Some(column) = columns.iter().find(|c| c.name == *name)
            && !matches!(self.tokens[self.at + 1].0, Token::Sign("." | "("))
        {
            self.at += 1;
            return Ok(column.value.clone());
        }
        self.expression()
    }

    // Patterns.

    fn pattern(&mut self) -> Result<Pattern> {
        let mut path = None;
        if matches!(self.next(), Token::Word(..)) && self.tokens[self.at + 1].0 == Token::Sign("=")
        {
            let name = self.name()?;
            path = Some(self.slot(&name));
            self.at += 1;
        }
        let start = self.node()?;
        let mut hops = Vec::new();
        while matches!(self.next(), Token::Sign("-" | "<")) {
            hops.push(self.hop()?);
        }
        Ok(Pattern {
            path,
            start,
            hops,
            reversed: false,
        })
    }

    fn node(&mut self) -> Result<Slot> {
        self.stop_at_unsupported()?;
        self.need("(")?;
        let slot = self.new_slot()?;
        while self.sign(":") {
            let label = self.name()?;
            if !label.eq_ignore_ascii_case("memory") {
                return invalid(format!(
                    "there is no label {label}: everything is a Memory, so write (m) and filter \
                     with WHERE"
                ));
            }
        }
        self.given(slot)?;
        self.need(")")?;
        Ok(slot)
    }

    fn hop(&mut self) -> Result<Hop> {
        let back = self.sign("<");
        self.need("-")?;
        let (mut kinds, mut least, mut most, mut many) = (vec![], 1, 1, false);
        let link = if self.sign("[") {
            let slot = self.new_slot()?;
            if self.sign(":") {
                loop {
                    kinds.push(super::plain(&self.name()?));
                    if !self.sign("|") {
                        break;
                    }
                    self.sign(":");
                }
            }
            if self.sign("*") {
                many = true;
                let from = self.maybe_whole();
                let has_end = self.sign("..");
                let to = if has_end { self.maybe_whole() } else { from };
                least = from.unwrap_or(1);
                most = to.unwrap_or(HOPS);
                self.cut_paths |= to.is_none();
                if most > HOPS || least > most {
                    return invalid(format!(
                        "a path can be up to {HOPS} links long, as in -[*1..{HOPS}]-"
                    ));
                }
            }
            if many && *self.next() == Token::Sign("{") {
                return invalid("values in braces only work on a single link; filter with WHERE");
            }
            self.given(slot)?;
            self.need("]")?;
            slot
        } else {
            self.nameless()
        };
        self.need("-")?;
        let way = match (back, self.sign(">")) {
            (true, false) => Way::In,
            (false, true) => Way::Out,
            _ => Way::Either,
        };
        Ok(Hop {
            link,
            kinds,
            way,
            least,
            most,
            many,
            to: self.node()?,
        })
    }

    /// The variable of a node or a link, which may be left out.
    fn new_slot(&mut self) -> Result<Slot> {
        match self.next() {
            Token::Word(..) => {
                let name = self.name()?;
                Ok(self.slot(&name))
            }
            _ => Ok(self.nameless()),
        }
    }

    fn slot(&mut self, name: &str) -> Slot {
        let known = self.names.iter().position(|known| known == name);
        known.unwrap_or_else(|| {
            self.names.push(name.to_owned());
            self.names.len() - 1
        })
    }

    fn nameless(&mut self) -> Slot {
        self.names.push(String::new());
        self.names.len() - 1
    }

    fn given(&mut self, slot: Slot) -> Result<()> {
        if !self.sign("{") {
            return Ok(());
        }
        loop {
            let name = self.name()?;
            self.need(":")?;
            let value = self.sum()?;
            let property = Expression::Property(slot, name);
            let equal = Expression::Two(Op::Equal, property.into(), value.into());
            self.given.push(equal);
            if !self.sign(",") {
                return self.need("}");
            }
        }
    }

    // Expressions, from the loosest to the tightest.

    fn expression(&mut self) -> Result<Expression> {
        let mut left = self.either()?;
        while self.word("OR") {
            left = Expression::Two(Op::Or, left.into(), self.either()?.into());
        }
        Ok(left)
    }

    fn either(&mut self) -> Result<Expression> {
        let mut left = self.both()?;
        while self.word("XOR") {
            left = Expression::Two(Op::Xor, left.into(), self.both()?.into());
        }
        Ok(left)
    }

    fn both(&mut self) -> Result<Expression> {
        let mut left = self.negation()?;
        while self.word("AND") {
            left = Expression::Two(Op::And, left.into(), self.negation()?.into());
        }
        Ok(left)
    }

    fn negation(&mut self) -> Result<Expression> {
        match self.word("NOT") {
            true => Ok(Expression::Not(self.negation()?.into())),
            false => self.comparison(),
        }
    }

    fn comparison(&mut self) -> Result<Expression> {
        let mut left = self.sum()?;
        // `1 < x < 3` means both.
        let mut chain: Option<Expression> = None;
        loop {
            let op = match self.next() {
                Token::Sign("=") => Op::Equal,
                Token::Sign("<>") => Op::Unequal,
                Token::Sign("<") => Op::Less,
                Token::Sign("<=") => Op::LessOrEqual,
                Token::Sign(">") => Op::More,
                Token::Sign(">=") => Op::MoreOrEqual,
                Token::Sign("=~") => {
                    return invalid(
                        "=~ isn't supported; use CONTAINS, STARTS WITH or ENDS WITH, with \
                         toLower(m.summary) to ignore capitals",
                    );
                }
                _ => break,
            };
            self.at += 1;
            let right = self.sum()?;
            let new = Expression::Two(op, left.into(), right.clone().into());
            chain = Some(match chain {
                Some(before) => Expression::Two(Op::And, before.into(), new.into()),
                None => new,
            });
            left = right;
        }
        if let Some(chain) = chain {
            return Ok(chain);
        }
        let op = if self.word("CONTAINS") {
            Op::Contains
        } else if self.word("IN") {
            Op::In
        } else if self.is_word("STARTS") || self.is_word("ENDS") {
            let op = match self.word("STARTS") {
                true => Op::StartsWith,
                false => {
                    self.at += 1;
                    Op::EndsWith
                }
            };
            if !self.word("WITH") {
                return self.expected("WITH");
            }
            op
        } else if self.word("IS") {
            let not = self.word("NOT");
            if !self.word("NULL") {
                return self.expected("NULL");
            }
            let is = Expression::IsNull(left.into());
            return Ok(if not { Expression::Not(is.into()) } else { is });
        } else {
            return Ok(left);
        };
        Ok(Expression::Two(op, left.into(), self.sum()?.into()))
    }

    fn sum(&mut self) -> Result<Expression> {
        let mut left = self.product()?;
        loop {
            let op = match self.next() {
                Token::Sign("+") => Op::Plus,
                Token::Sign("-") => Op::Minus,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expression::Two(op, left.into(), self.product()?.into());
        }
    }

    fn product(&mut self) -> Result<Expression> {
        let mut left = self.single()?;
        loop {
            let op = match self.next() {
                Token::Sign("*") => Op::Times,
                Token::Sign("/") => Op::Over,
                Token::Sign("%") => Op::Rest,
                _ => return Ok(left),
            };
            self.at += 1;
            left = Expression::Two(op, left.into(), self.single()?.into());
        }
    }

    fn single(&mut self) -> Result<Expression> {
        self.stop_at_unsupported()?;
        if *self.next() == Token::Sign("(") {
            return self.pattern_or_group();
        }
        let (token, from) = self.tokens[self.at].clone();
        self.at += 1;
        let value = match token {
            Token::Text(text) => Value::Text(text),
            Token::Whole(n) => Value::Whole(n),
            Token::Broken(n) => Value::Broken(n),
            Token::Sign("-") => {
                let zero = Expression::Value(Value::Whole(0));
                return Ok(Expression::Two(
                    Op::Minus,
                    zero.into(),
                    self.single()?.into(),
                ));
            }
            Token::Sign("[") => {
                return Ok(Expression::List(self.list("]")?));
            }
            Token::Word(word, false) if word.eq_ignore_ascii_case("true") => Value::Truth(true),
            Token::Word(word, false) if word.eq_ignore_ascii_case("false") => Value::Truth(false),
            Token::Word(word, false) if word.eq_ignore_ascii_case("null") => Value::Null,
            Token::Word(word, false) if word.eq_ignore_ascii_case("exists") => {
                return self.exists();
            }
            Token::Word(word, _) => return self.named(word),
            _ => {
                self.at -= 1;
                debug_assert_eq!(self.tokens[self.at].1, from);
                return self.expected("a value");
            }
        };
        Ok(Expression::Value(value))
    }

    fn named(&mut self, word: String) -> Result<Expression> {
        if self.sign("(") {
            return self.call(word);
        }
        if self.sign(".") {
            let property = self.name()?;
            if *self.next() == Token::Sign("(") {
                return invalid(format!("there is no function {word}.{property}"));
            }
            return Ok(Expression::Property(self.slot(&word), property));
        }
        Ok(Expression::Variable(self.slot(&word)))
    }

    fn call(&mut self, word: String) -> Result<Expression> {
        let name = word.to_lowercase();
        let total = match name.as_str() {
            "count" => Some(Total::Count),
            "collect" => Some(Total::Collect),
            "sum" => Some(Total::Sum),
            "avg" => Some(Total::Average),
            "min" => Some(Total::Least),
            "max" => Some(Total::Most),
            _ => None,
        };
        if let Some(total) = total {
            if total == Total::Count && self.sign("*") {
                self.need(")")?;
                return Ok(Expression::Total(total, false, None));
            }
            let distinct = self.word("DISTINCT");
            let of = self.expression()?;
            self.need(")")?;
            if of.has_total() {
                return invalid("a total of a total takes a second query");
            }
            return Ok(Expression::Total(total, distinct, Some(of.into())));
        }
        // `duration({days: 30})` is how it is most often written.
        if name == "duration" && self.sign("{") {
            let mut days = 0;
            loop {
                let unit = self.name()?;
                self.need(":")?;
                let count = self.whole()?;
                days += super::value::days(&unit, count as i64)?;
                if !self.sign(",") {
                    break;
                }
            }
            self.need("}")?;
            self.need(")")?;
            return Ok(Expression::Value(Value::Days(days)));
        }
        let known = FUNCTIONS
            .split(", ")
            .any(|f| f.eq_ignore_ascii_case(&word) || f == "toLower" && name == "lower");
        let name = match name.as_str() {
            "lower" => "tolower".into(),
            "upper" => "toupper".into(),
            "datetime" | "localdatetime" => "date".into(),
            _ if known => name,
            _ => {
                return invalid(format!(
                    "there is no function {word}; there are {FUNCTIONS}"
                ));
            }
        };
        let arguments = self.list(")")?;
        let fits = match name.as_str() {
            "coalesce" => !arguments.is_empty(),
            "date" => arguments.len() < 2,
            "round" => (1..=2).contains(&arguments.len()),
            _ => arguments.len() == 1,
        };
        if !fits {
            return invalid(format!("{word} takes a different number of values"));
        }
        Ok(Expression::Call(name, arguments))
    }

    fn list(&mut self, end: &'static str) -> Result<Vec<Expression>> {
        let mut all = Vec::new();
        if self.sign(end) {
            return Ok(all);
        }
        loop {
            all.push(self.expression()?);
            if !self.sign(",") {
                self.need(end)?;
                return Ok(all);
            }
        }
    }

    /// `(a)-->(b)` is a condition, while `(a.strength + 1)` is a value.
    fn pattern_or_group(&mut self) -> Result<Expression> {
        let (at, names, given) = (self.at, self.names.len(), self.given.len());
        match self.pattern() {
            Ok(pattern) if !pattern.hops.is_empty() => {
                let given = self.given.split_off(given);
                return Ok(Expression::Exists(vec![pattern], all_of(given)));
            }
            // It went as far as a link, so that is what was meant.
            Err(e)
                if self.tokens[at..self.at]
                    .iter()
                    .any(|t| t.0 == Token::Sign("[")) =>
            {
                return Err(e);
            }
            _ => {}
        }
        self.at = at + 1;
        self.names.truncate(names);
        self.given.truncate(given);
        let inside = self.expression()?;
        self.need(")")?;
        Ok(inside)
    }

    /// `exists(m.reviewed)`, `exists((a)-->(b))` or `EXISTS { MATCH ... WHERE ... }`.
    fn exists(&mut self) -> Result<Expression> {
        if self.sign("(") {
            let inside = self.expression()?;
            self.need(")")?;
            return Ok(match inside {
                Expression::Exists(..) => inside,
                other => Expression::Not(Expression::IsNull(other.into()).into()),
            });
        }
        self.need("{")?;
        self.word("MATCH");
        let given = self.given.len();
        let mut patterns = vec![self.pattern()?];
        while self.sign(",") {
            patterns.push(self.pattern()?);
        }
        let mut conditions = Vec::new();
        if self.word("WHERE") {
            conditions.push(self.expression()?);
        }
        self.need("}")?;
        conditions.extend(self.given.split_off(given));
        Ok(Expression::Exists(patterns, all_of(conditions)))
    }

    // Tokens.

    fn next(&self) -> &Token {
        &self.tokens[self.at].0
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.next(), Token::Word(next, false) if next.eq_ignore_ascii_case(word))
    }

    fn word(&mut self, word: &str) -> bool {
        let is = self.is_word(word);
        self.at += usize::from(is);
        is
    }

    fn sign(&mut self, sign: &str) -> bool {
        let is = matches!(self.next(), Token::Sign(next) if *next == sign);
        self.at += usize::from(is);
        is
    }

    fn need(&mut self, sign: &str) -> Result<()> {
        match self.sign(sign) {
            true => Ok(()),
            false => self.expected(sign),
        }
    }

    fn name(&mut self) -> Result<String> {
        let Token::Word(name, _) = self.next().clone() else {
            return self.expected("a name");
        };
        self.at += 1;
        Ok(name)
    }

    fn maybe_whole(&mut self) -> Option<usize> {
        let Token::Whole(n) = *self.next() else {
            return None;
        };
        self.at += 1;
        usize::try_from(n).ok()
    }

    fn whole(&mut self) -> Result<usize> {
        match self.maybe_whole() {
            Some(n) => Ok(n),
            None => self.expected("a whole number"),
        }
    }

    fn stop_at_unsupported(&self) -> Result<()> {
        // `all` or `none` could also be somebody's variable.
        let called = self.tokens.get(self.at + 1).map(|t| &t.0) == Some(&Token::Sign("("));
        match self.next() {
            Token::Word(word, false) if called || word.eq_ignore_ascii_case("case") => {
                match instead(word) {
                    Some(hint) => invalid(hint),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    fn expected<T>(&self, what: &str) -> Result<T> {
        let (token, at) = &self.tokens[self.at];
        if let Token::Word(word, false) = token
            && let Some(hint) = instead(word)
        {
            return invalid(hint);
        }
        let rest: String = self.text[*at..].chars().take(30).collect();
        match token {
            Token::End => invalid(format!("the query ends where {what} should come")),
            _ => invalid(format!("expected {what} at \"{}\"", rest.trim_end())),
        }
    }
}

fn all_of(conditions: Vec<Expression>) -> Option<Box<Expression>> {
    let and = |a: Expression, b| Expression::Two(Op::And, a.into(), Box::new(b));
    conditions.into_iter().reduce(and).map(Box::new)
}
