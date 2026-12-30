//! Reads bank statements from the text of their PDF: by a fixed reader where one knows the layout,
//! and otherwise from what an assistant read, held against that same text.
//!
//! A statement says the same thing several ways: a balance after every line, totals for the
//! period, and an opening and closing balance. A reading is only used when all of them agree,
//! so a line that was missed, invented or misread cannot get through.

use std::collections::{BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::bankcsv::{sha, ParsedRow};
use crate::docfacts::{amounts_at, name_words, squeeze, MONTHS};
use crate::money::format_cents;
use crate::{invalid, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatementLine {
    pub date: NaiveDate,
    /// The date as printed. A card statement can date a purchase before its period begins; the line then counts from the
    /// period's first day, and this keeps what was printed.
    pub printed_date: NaiveDate,
    /// What the bank calls the movement, such as "Debit Card Purchase".
    pub kind: String,
    /// Who it was with, as printed under the line.
    pub details: String,
    /// The bank's own number for the line, without leading zeros, as its exports give it.
    pub reference: Option<String>,
    /// Positive is money in.
    pub amount_cents: i64,
    /// The balance the statement prints after this line.
    pub balance_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Statement {
    /// Which reader understood it.
    pub reader: String,
    pub issuer: String,
    /// The last digits of the account number, as printed.
    pub account_ending: Option<String>,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub opening_cents: i64,
    pub closing_cents: i64,
    /// The statement's own total of money in.
    pub credits_cents: i64,
    /// The statement's own total of money out, as a negative amount.
    pub debits_cents: i64,
    /// The opening and closing balances as the list of lines states them, when it does.
    pub listed_opening_cents: Option<i64>,
    pub listed_closing_cents: Option<i64>,
    pub lines: Vec<StatementLine>,
}

/// One bank's statement layout.
pub trait StatementReader: Sync {
    fn name(&self) -> &'static str;
    fn recognizes(&self, text: &str) -> bool;
    fn parse(&self, text: &str) -> CoreResult<Statement>;
}

pub static READERS: &[&dyn StatementReader] = &[&AmexChecking];

/// Reads a statement with whichever reader knows its layout.
pub fn read(text: &str) -> CoreResult<Statement> {
    match READERS.iter().find(|r| r.recognizes(text)) {
        Some(reader) => reader.parse(text),
        None => invalid("no fixed reader knows this statement's layout (known: American Express business checking), so an assistant has to read it"),
    }
}

/// Everything in the statement that does not agree with itself. Empty means it adds up.
pub fn check(s: &Statement) -> Vec<String> {
    let mut problems = Vec::new();
    if s.period_start > s.period_end {
        problems.push("the period ends before it starts".to_string());
    }
    match s.listed_opening_cents {
        Some(listed) if listed != s.opening_cents => {
            problems.push(format!("the summary opens at {} but the list of lines opens at {}", format_cents(s.opening_cents), format_cents(listed)))
        }
        _ => {}
    }
    let mut balance = s.opening_cents;
    let mut previous: Option<NaiveDate> = None;
    let mut seen = std::collections::HashSet::new();
    for (i, line) in s.lines.iter().enumerate() {
        let name = format!("line {} ({} {})", i + 1, line.date, format_cents(line.amount_cents));
        balance += line.amount_cents;
        if balance != line.balance_cents {
            problems.push(format!("{name}: the balance after it should be {} but the statement prints {}", format_cents(balance), format_cents(line.balance_cents)));
            // Carry on from what is printed, so that one bad line is reported once.
            balance = line.balance_cents;
        }
        if line.date < s.period_start || line.date > s.period_end {
            problems.push(format!("{name}: its date is outside the statement period"));
        }
        if previous.is_some_and(|p| line.date < p) {
            problems.push(format!("{name}: it is dated before the line above it"));
        }
        previous = Some(line.date);
        if let Some(reference) = &line.reference {
            if !seen.insert(reference.as_str()) {
                problems.push(format!("{name}: its number {reference} appears twice"));
            }
        }
    }
    if balance != s.closing_cents {
        problems.push(format!("the lines end at {} but the statement closes at {}", format_cents(balance), format_cents(s.closing_cents)));
    }
    match s.listed_closing_cents {
        Some(listed) if listed != s.closing_cents => {
            problems.push(format!("the summary closes at {} but the list of lines closes at {}", format_cents(s.closing_cents), format_cents(listed)))
        }
        _ => {}
    }
    let credits: i64 = s.lines.iter().map(|l| l.amount_cents).filter(|a| *a > 0).sum();
    let debits: i64 = s.lines.iter().map(|l| l.amount_cents).filter(|a| *a < 0).sum();
    if credits != s.credits_cents {
        problems.push(format!("money in adds up to {} but the statement's total is {}", format_cents(credits), format_cents(s.credits_cents)));
    }
    if debits != s.debits_cents {
        problems.push(format!("money out adds up to {} but the statement's total is {}", format_cents(debits), format_cents(s.debits_cents)));
    }
    problems
}

/// The bank's number for a line as its exports give it: digits without leading zeros.
pub fn normal_reference(reference: &str) -> String {
    let trimmed = reference.trim().trim_start_matches('\'').trim_start_matches('0');
    if trimmed.is_empty() { "0".to_string() } else { trimmed.to_string() }
}

impl StatementLine {
    /// The line as a bank line to import, keyed the same way as the bank's own export of it.
    pub fn as_row(&self) -> ParsedRow {
        let description = [self.kind.as_str(), self.details.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
        let dedup_key = match &self.reference {
            Some(reference) => sha(&["id", reference]),
            None => sha(&["statement", &self.date.to_string(), &self.amount_cents.to_string(), &self.balance_cents.to_string()]),
        };
        ParsedRow {
            posted_date: self.date,
            amount_cents: self.amount_cents,
            raw: serde_json::to_value(self).expect("a statement line serializes"),
            description,
            external_id: self.reference.clone(),
            dedup_key,
            kind: None,
            collected_tax_cents: None,
        }
    }
}

impl Statement {
    /// Its lines as bank lines to import. Two lines that are alike in everything, balance included, stay two.
    pub fn rows(&self) -> Vec<ParsedRow> {
        let mut seen: HashMap<String, usize> = HashMap::new();
        self.lines
            .iter()
            .map(|line| {
                let mut row = line.as_row();
                let earlier = seen.entry(row.dedup_key.clone()).or_default();
                if *earlier > 0 && line.reference.is_none() {
                    row.dedup_key = sha(&[&row.dedup_key, &earlier.to_string()]);
                }
                *earlier += 1;
                row
            })
            .collect()
    }
}

/// How the readings of assistants are named, where a fixed reader gives its own name.
pub const ASSISTANT: &str = "assistant";

/// A line as an assistant read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadLine {
    pub date: NaiveDate,
    /// The words of the line, as printed.
    pub description: String,
    /// Positive is money in.
    pub amount_cents: i64,
    /// The balance printed after this line, on statements that print one for each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_cents: Option<i64>,
}

/// A statement as an assistant read it. It is a claim about a document: used only once it adds up, agrees with the
/// document's text, and someone else has compared the two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementReading {
    pub document_id: i64,
    pub bank_account_id: i64,
    pub issuer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ending: Option<String>,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub opening_cents: i64,
    pub closing_cents: i64,
    /// The statement's own total of money in, when it prints one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money_in_cents: Option<i64>,
    /// The same of money out, as a negative amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money_out_cents: Option<i64>,
    pub lines: Vec<ReadLine>,
}

/// A card statement can list a purchase made this long before its period began.
const EARLY_DAYS: i64 = 31;
/// Problems told at once. More than this says the reading as a whole is off.
const MOST_PROBLEMS: usize = 12;

impl StatementReading {
    /// The reading in the form every statement has. A balance that is not printed is worked out.
    pub fn statement(&self) -> Statement {
        let mut read: Vec<&ReadLine> = self.lines.iter().collect();
        // Some banks list money in and money out apart. With a balance on each line the printed order is what it was worked out in.
        if self.lines.iter().all(|l| l.balance_cents.is_none()) {
            read.sort_by_key(|l| l.date);
        }
        let mut balance = self.opening_cents;
        let lines: Vec<StatementLine> = read
            .into_iter()
            .map(|l| {
                balance = balance.saturating_add(l.amount_cents);
                StatementLine {
                    date: l.date.max(self.period_start),
                    printed_date: l.date,
                    kind: String::new(),
                    details: l.description.split_whitespace().collect::<Vec<_>>().join(" "),
                    reference: None,
                    amount_cents: l.amount_cents,
                    balance_cents: l.balance_cents.unwrap_or(balance),
                }
            })
            .collect();
        let total = |wanted: fn(&i64) -> bool| lines.iter().map(|l| l.amount_cents).filter(wanted).fold(0i64, i64::saturating_add);
        Statement {
            reader: ASSISTANT.to_string(),
            issuer: self.issuer.trim().to_string(),
            account_ending: self.account_ending.clone(),
            period_start: self.period_start,
            period_end: self.period_end,
            opening_cents: self.opening_cents,
            closing_cents: self.closing_cents,
            credits_cents: self.money_in_cents.unwrap_or_else(|| total(|a| *a > 0)),
            debits_cents: self.money_out_cents.unwrap_or_else(|| total(|a| *a < 0)),
            listed_opening_cents: None,
            listed_closing_cents: None,
            lines,
        }
    }

    /// Everything that speaks against the reading: it does not add up, or says what the document's text does not.
    /// `card` is whether the account is a credit card, whose balance is what is owed. Empty means nothing does, which is not
    /// yet proof: a name on the wrong line, or two lines left out that cancel, still take someone to compare the two.
    pub fn check(&self, text: &str, card: bool) -> Vec<String> {
        let mut problems = Vec::new();
        if self.issuer.trim().is_empty() {
            problems.push("the bank's name is missing".to_string());
        }
        if (self.period_end - self.period_start).num_days() > 366 {
            problems.push("the period is longer than a year".to_string());
        }
        let year = self.period_end.year();
        if !prints_year(text, year) {
            problems.push(format!("the year {year} is not printed on the statement"));
        }
        for (i, line) in self.lines.iter().enumerate() {
            let name = format!("line {} ({} {})", i + 1, line.date, format_cents(line.amount_cents));
            if line.amount_cents == 0 {
                problems.push(format!("{name}: it moves no money, so leave it out"));
            }
            if line.date < self.period_start && !(card && (self.period_start - line.date).num_days() <= EARLY_DAYS) {
                problems.push(format!("{name}: its date is before the statement period"));
            }
            if line.description.trim().is_empty() {
                problems.push(format!("{name}: it has no description"));
            }
        }
        problems.extend(check(&self.statement()));

        // What the reading says has to be printed, as often as it says it.
        let printed = figures(text, card);
        let mut left: HashMap<i64, usize> = HashMap::new();
        for figure in &printed {
            *left.entry(figure.cents).or_default() += 1;
        }
        for (what, cents) in [("opening balance", Some(self.opening_cents)), ("closing balance", Some(self.closing_cents)), ("total of money in", self.money_in_cents), ("total of money out", self.money_out_cents)] {
            let Some(cents) = cents else { continue };
            if !left.contains_key(&cents.abs()) {
                problems.push(format!("the {what} of {} is not printed on the statement", format_cents(cents)));
            }
        }
        // A bank prints a minus where the holder owes it, and a card issuer where it owes the holder.
        for (what, cents) in [("opening", self.opening_cents), ("closing", self.closing_cents)] {
            let unusual = if card { cents > 0 } else { cents < 0 };
            if unusual && !printed.iter().any(|f| f.cents == cents.abs() && f.marked) {
                problems.push(if card {
                    format!("the {what} balance is given as {}, but on a card what is owed is a negative balance, and the statement does not mark this one as a credit", format_cents(cents))
                } else {
                    format!("the {what} balance is given as {}, but the statement prints it without a minus", format_cents(cents))
                });
            }
        }
        let days = month_days(text);
        let squeezed = squeeze(text);
        for (i, line) in self.lines.iter().enumerate() {
            let name = format!("line {} ({} {})", i + 1, line.date, format_cents(line.amount_cents));
            match left.get_mut(&line.amount_cents.abs()) {
                Some(times) if *times > 0 => *times -= 1,
                Some(_) => problems.push(format!("{name}: the reading has this amount more often than the statement prints it")),
                None => problems.push(format!("{name}: this amount is not printed on the statement"))
            }
            if !days.contains(&(line.date.month(), line.date.day())) {
                problems.push(format!("{name}: this date is not printed on the statement"));
            }
            let strange: Vec<&str> = line.description.split_whitespace().filter(|w| !squeezed.contains(&squeeze(w))).collect();
            if !strange.is_empty() {
                problems.push(format!("{name}: the statement does not say \"{}\"", strange.join(" ")));
            }
        }
        if problems.len() > MOST_PROBLEMS {
            let more = problems.len() - MOST_PROBLEMS;
            problems.truncate(MOST_PROBLEMS);
            problems.push(format!("and {more} more"));
        }
        problems
    }

    /// Amounts the document prints that the reading does not account for: a line that was left out, or a figure that is none.
    pub fn unused_amounts(&self, text: &str) -> Vec<i64> {
        let mut counts: HashMap<i64, i64> = HashMap::new();
        for line in &self.lines {
            *counts.entry(line.amount_cents.abs()).or_default() += 1;
        }
        let statement = self.statement();
        // A total or a balance may be printed any number of times.
        let figures_of_its_own: BTreeSet<i64> = [self.opening_cents, self.closing_cents, statement.credits_cents, statement.debits_cents, 0]
            .into_iter()
            .chain(statement.lines.iter().map(|l| l.balance_cents))
            .map(i64::abs)
            .collect();
        let mut unused = BTreeSet::new();
        for figure in figures(text, false) {
            let known = counts.entry(figure.cents).or_default();
            if *known > 0 {
                *known -= 1;
            } else if !figures_of_its_own.contains(&figure.cents) {
                unused.insert(figure.cents);
            }
        }
        unused.into_iter().collect()
    }
}

/// An amount printed in a text, without its sign.
struct Figure {
    cents: i64,
    /// Printed as the opposite of the usual: -$5.00, ($5.00), $5.00-, on a card $5.00 CR, at a bank $5.00 OD.
    marked: bool,
}

/// Every amount in the text. Unlike an invoice, a statement may print cents alone, as in ".13" of interest.
fn figures(text: &str, card: bool) -> Vec<Figure> {
    let chars: Vec<char> = text.chars().collect();
    let marks: &[&str] = if card { &["CR"] } else { &["OD", "DR"] };
    let mut spans = amounts_at(&chars);
    for i in 0..chars.len() {
        let digit = |at: usize| chars.get(at).and_then(|c| c.to_digit(10));
        if chars[i] == '.' && (i == 0 || !chars[i - 1].is_alphanumeric()) && digit(i + 3).is_none() {
            if let (Some(tens), Some(ones)) = (digit(i + 1), digit(i + 2)) {
                spans.push((i, i + 3, (tens * 10 + ones) as i64));
            }
        }
    }
    spans
        .into_iter()
        .map(|(start, end, cents)| {
            let before = chars[..start].iter().rev().find(|c| **c != '$');
            let after: String = chars[end..].iter().take(4).collect::<String>().trim_start().to_uppercase();
            let marked = matches!(before, Some('-' | '\u{2212}' | '(')) || marks.iter().any(|m| after.starts_with(m)) || chars.get(end) == Some(&'-');
            Figure { cents, marked }
        })
        .collect()
}

fn prints_year(text: &str, year: i32) -> bool {
    let short = format!("{:02}", year.rem_euclid(100));
    text.split(|c: char| !c.is_ascii_digit()).any(|digits| digits == year.to_string()) || text.split(|c: char| !(c.is_ascii_digit() || c == '/' || c == '-')).any(|token| {
        let parts: Vec<&str> = token.split(['/', '-']).collect();
        matches!(parts.as_slice(), [_, _, last] if *last == short)
    }) || squeeze(text).contains(&year.to_string())
}

/// The days printed in a text as month and day, with or without a year: 03/02, 3-2-26, Mar 2, 02 March, 2026-03-02.
fn month_days(text: &str) -> BTreeSet<(u32, u32)> {
    let mut found = BTreeSet::new();
    let mut add = |month: u32, day: u32| {
        // Any leap year: whether the day exists that year is for the date itself to say.
        if NaiveDate::from_ymd_opt(2024, month, day).is_some() {
            found.insert((month, day));
        }
    };
    for token in text.split(|c: char| !(c.is_ascii_digit() || c == '/' || c == '-')) {
        let parts: Vec<u32> = token.split(['/', '-']).map(|p| p.parse().unwrap_or(0)).collect();
        match parts.as_slice() {
            // Month first or day first is the bank's custom; either way the day is printed.
            [a, b] | [a, b, _] if *a <= 31 => {
                add(*a, *b);
                add(*b, *a);
            }
            [_, month, day] => add(*month, *day),
            _ => {}
        }
    }
    let mut words: Vec<String> = Vec::new();
    let mut last: Option<bool> = None;
    for c in text.chars() {
        let kind = c.is_alphanumeric().then(|| c.is_ascii_digit());
        match kind {
            Some(_) if kind == last => words.last_mut().expect("a word was begun").extend(c.to_lowercase()),
            Some(_) => words.push(c.to_lowercase().collect()),
            None => {}
        }
        last = kind;
    }
    let day = |word: Option<&String>| word.filter(|w| w.len() <= 2).and_then(|w| w.parse::<u32>().ok());
    for (i, word) in words.iter().enumerate() {
        let Some(month) = MONTHS.iter().position(|m| word == m || *word == m[..3] || (word == "sept" && *m == "september")) else { continue };
        for near in [day(words.get(i + 1)), i.checked_sub(1).and_then(|before| day(words.get(before)))].into_iter().flatten() {
            add(month as u32 + 1, near);
        }
    }
    found
}

/// A line of an account, from whichever list it is in.
#[derive(Debug, Clone)]
pub struct Listed {
    pub date: NaiveDate,
    /// Another day it may be under, such as the day of the purchase.
    pub other_date: Option<NaiveDate>,
    pub amount_cents: i64,
    pub text: String,
}

impl Listed {
    fn days_from(&self, other: &Listed) -> i64 {
        let days = |l: &Listed| std::iter::once(l.date).chain(l.other_date).collect::<Vec<_>>();
        days(self).iter().flat_map(|a| days(other).into_iter().map(move |b| (*a - b).num_days().abs())).min().unwrap_or(i64::MAX)
    }
}

/// How two lists of the same account's lines correspond.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    /// For each line of the first list, the line of the second it is.
    pub paired: Vec<Option<usize>>,
    /// Lines of the first list that could be more than one of the second, or compete with another for it.
    pub unclear: Vec<usize>,
}

/// How far apart two lists may date the same line.
pub const PAIR_DAYS: i64 = 3;

/// Pairs lines that carry no number of the bank's: the same amount on the same day, then the same amount within a few days
/// where only one reading of it is possible. Each line is used once.
pub fn pair_lines(these: &[Listed], those: &[Listed]) -> Pairing {
    let mut paired: Vec<Option<usize>> = vec![None; these.len()];
    let mut taken = vec![false; those.len()];
    // Of several equal amounts in a day, those that name the same party first.
    for by_name in [true, false] {
        for (i, line) in these.iter().enumerate() {
            if paired[i].is_some() {
                continue;
            }
            let words = name_words(&line.text);
            let same_day = those.iter().enumerate().filter(|(j, o)| !taken[*j] && o.amount_cents == line.amount_cents && line.days_from(o) == 0);
            let best = same_day.map(|(j, o)| (words.intersection(&name_words(&o.text)).count(), j)).filter(|(shared, _)| !by_name || *shared > 0).max_by_key(|(shared, j)| (*shared, std::cmp::Reverse(*j)));
            if let Some((_, j)) = best {
                taken[j] = true;
                paired[i] = Some(j);
            }
        }
    }
    let mut unclear = Vec::new();
    let amounts: BTreeSet<i64> = these.iter().zip(&paired).filter(|(_, p)| p.is_none()).map(|(l, _)| l.amount_cents).collect();
    for amount in amounts {
        let mut mine: Vec<usize> = (0..these.len()).filter(|i| paired[*i].is_none() && these[*i].amount_cents == amount).collect();
        let mut other: Vec<usize> = (0..those.len()).filter(|j| !taken[*j] && those[*j].amount_cents == amount).collect();
        mine.sort_by_key(|i| these[*i].date);
        other.sort_by_key(|j| those[*j].date);
        while let Some(first) = mine.first().copied() {
            // Everything that hangs together with the first line, through lines within reach of each other.
            let (mut group, mut theirs) = (vec![first], Vec::new());
            loop {
                let before = group.len() + theirs.len();
                theirs = other.iter().copied().filter(|j| group.iter().any(|i| these[*i].days_from(&those[*j]) <= PAIR_DAYS)).collect::<Vec<_>>();
                group = mine.iter().copied().filter(|i| *i == first || theirs.iter().any(|j| these[*i].days_from(&those[*j]) <= PAIR_DAYS)).collect();
                if group.len() + theirs.len() == before {
                    break;
                }
            }
            let in_order = group.len() == theirs.len() && group.iter().zip(&theirs).all(|(i, j)| these[*i].days_from(&those[*j]) <= PAIR_DAYS);
            if in_order {
                for (i, j) in group.iter().zip(&theirs) {
                    paired[*i] = Some(*j);
                }
            } else if !theirs.is_empty() {
                unclear.extend(&group);
            }
            mine.retain(|i| !group.contains(i));
            other.retain(|j| !theirs.contains(j));
        }
    }
    unclear.sort_unstable();
    Pairing { paired, unclear }
}

/// "$1,234.56" or "-$0.30", in cents.
fn money(token: &str) -> Option<i64> {
    let (negative, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let rest = rest.strip_prefix('$')?;
    let (whole, cents) = rest.split_once('.')?;
    if whole.is_empty() || cents.len() != 2 || !cents.bytes().all(|b| b.is_ascii_digit()) || !whole.bytes().all(|b| b.is_ascii_digit() || b == b',') {
        return None;
    }
    let whole: i64 = whole.replace(',', "").parse().ok()?;
    let value = whole.checked_mul(100)?.checked_add(cents.parse().ok()?)?;
    Some(if negative { -value } else { value })
}

fn date(token: &str) -> Option<NaiveDate> {
    if token.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(token, "%m/%d/%Y").ok()
}

/// A line that begins with a date: the date and what follows it.
fn dated(line: &str) -> Option<(NaiveDate, &str)> {
    let (first, rest) = line.split_once(' ')?;
    Some((date(first)?, rest.trim()))
}

/// A line that ends with an amount and the balance after it: what comes before them, and the two.
fn amounts_at_end(line: &str) -> Option<(&str, i64, i64)> {
    let (rest, balance) = line.rsplit_once(' ').unwrap_or(("", line));
    let balance = money(balance.trim())?;
    let rest = rest.trim_end();
    let (rest, amount) = rest.rsplit_once(' ').unwrap_or(("", rest));
    Some((rest.trim(), money(amount.trim())?, balance))
}

fn last_money(line: &str) -> Option<i64> {
    money(line.rsplit(' ').next()?)
}

/// American Express business checking statements.
pub struct AmexChecking;

impl StatementReader for AmexChecking {
    fn name(&self) -> &'static str {
        "amex_business_checking"
    }

    fn recognizes(&self, text: &str) -> bool {
        text.contains("American Express") && text.contains("Account Activity") && text.contains("Beginning Balance as of")
    }

    fn parse(&self, text: &str) -> CoreResult<Statement> {
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let after = |prefix: &str| lines.iter().find_map(|l| l.strip_prefix(prefix)).map(str::trim);
        let missing = |what: &str| crate::CoreError::Invalid(format!("the statement does not show {what}"));

        let opening = after("Beginning Balance as of ").ok_or_else(|| missing("a beginning balance"))?;
        let closing = after("Ending Balance as of ").ok_or_else(|| missing("an ending balance"))?;
        let balance_on = |text: &str, what: &str| -> CoreResult<(NaiveDate, i64)> {
            let parts: Vec<&str> = text.split_whitespace().collect();
            match parts.as_slice() {
                [day, amount] => match (date(day), money(amount)) {
                    (Some(day), Some(amount)) => Ok((day, amount)),
                    _ => invalid(format!("the statement's {what} could not be read from {text:?}")),
                },
                _ => invalid(format!("the statement's {what} could not be read from {text:?}")),
            }
        };
        let (period_start, opening_cents) = balance_on(opening, "beginning balance")?;
        let (period_end, closing_cents) = balance_on(closing, "ending balance")?;
        let total = |prefix: &str, what: &str| -> CoreResult<i64> {
            let text = after(prefix).ok_or_else(|| missing(what))?;
            money(text).ok_or_else(|| crate::CoreError::Invalid(format!("the statement's {what} could not be read from {text:?}")))
        };
        let credits_cents = total("Total Credits This Period ", "total credits")?;
        let debits_cents = total("Total Debits This Period ", "total debits")?;
        if credits_cents < 0 || debits_cents > 0 {
            return invalid("the statement's totals have unexpected signs");
        }
        let account_ending = lines.iter().find_map(|l| {
            let rest = l.split_once("Account Ending:")?.1.trim_start().trim_start_matches('*');
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            (!digits.is_empty()).then_some(digits)
        });

        struct Open {
            date: NaiveDate,
            kind: String,
            details: Vec<String>,
            reference: Option<String>,
        }
        let mut open: Option<Open> = None;
        let mut out: Vec<StatementLine> = Vec::new();
        let (mut listed_opening_cents, mut listed_closing_cents) = (None, None);
        let unfinished = |o: &Open| crate::CoreError::Invalid(format!("the line dated {} ({}) has no amount: the statement's text is not laid out as expected", o.date, o.kind));
        // Text before the amounts on a closing line is either the line's number or one more detail.
        fn absorb(o: &mut Open, text: &str) {
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            match text.strip_prefix("ID ") {
                Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && o.reference.is_none() => o.reference = Some(normal_reference(id)),
                _ => o.details.push(text.split_whitespace().collect::<Vec<_>>().join(" ")),
            }
        }
        let finish = |o: Open, amount_cents: i64, balance_cents: i64| StatementLine {
            date: o.date,
            printed_date: o.date,
            kind: o.kind,
            details: o.details.join(" "),
            reference: o.reference,
            amount_cents,
            balance_cents,
        };

        for line in &lines {
            if let Some((day, rest)) = dated(line) {
                if let Some(o) = &open {
                    return Err(unfinished(o));
                }
                if rest.starts_with("Beginning Balance") {
                    listed_opening_cents = last_money(rest);
                } else if rest.starts_with("Ending Balance") {
                    listed_closing_cents = last_money(rest);
                } else if let Some((kind, amount, balance)) = amounts_at_end(rest) {
                    out.push(finish(Open { date: day, kind: kind.to_string(), details: Vec::new(), reference: None }, amount, balance));
                } else {
                    open = Some(Open { date: day, kind: rest.to_string(), details: Vec::new(), reference: None });
                }
                continue;
            }
            let Some(o) = open.as_mut() else { continue };
            // A line cut in two by a page break is refused rather than pieced together by guesswork.
            if line.starts_with("Continued on next page") || line.starts_with("Date Description") || line.starts_with("Statement Date:") {
                return Err(unfinished(o));
            }
            match amounts_at_end(line) {
                Some((before, amount, balance)) => {
                    absorb(o, before);
                    out.push(finish(open.take().expect("a line is open"), amount, balance));
                }
                None => absorb(o, line),
            }
        }
        if let Some(o) = &open {
            return Err(unfinished(o));
        }

        Ok(Statement {
            reader: self.name().to_string(),
            issuer: "American Express".to_string(),
            account_ending,
            period_start,
            period_end,
            opening_cents,
            closing_cents,
            credits_cents,
            debits_cents,
            listed_opening_cents,
            listed_closing_cents,
            lines: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout of a real statement's text, with made-up content.
    const SAMPLE: &str = "
Business Checking Account Statement

Acme Inc

Statement Date: 03/31/2026  Account Ending: *9911  Account Name: Operations
 p. 1/2

Accounts offered by American Express National Bank. Member FDIC.

Statement Summary

Beginning Balance as of 03/01/2026 $1,000.00

Total Credits This Period $250.13

Total Debits This Period -$75.00

Ending Balance as of 03/31/2026 $1,175.13
 Interest Summary

Earned Period 03/01/2026 - 03/31/2026

Account Activity

Date Description Credits Debits Balance

03/01/2026 Beginning Balance $1,000.00

03/02/2026 Debit Card Purchase

510000 HOSTCO*SERVERS

HOSTCO.EXAMPLE US XXXXXXXXXXXX0000

ID 000001111
 -$25.00 $975.00

Continued on next page

Acme Inc

Statement Date: 03/31/2026  Account Ending: *9911  Account Name: Operations p. 2/2

Date Description Credits Debits Balance

03/09/2026 Online Transfer / Payment: Credit

PAYCO TRANSFER *****0001

ID 000002222
 $250.00 $1,225.00

03/18/2026 Debit Card Purchase

510000 TOOLS INC 1 MAIN STREET

ID 000003333
 -$50.00 $1,175.00

03/31/2026 Interest Deposit

ID 000004444 $0.13 $1,175.13

03/31/2026 Ending Balance $1,175.13
";

    #[test]
    fn reads_every_line_and_adds_up() {
        let s = read(SAMPLE).unwrap();
        assert_eq!(check(&s), Vec::<String>::new());
        assert_eq!((s.reader.as_str(), s.account_ending.as_deref()), ("amex_business_checking", Some("9911")));
        assert_eq!((s.period_start.to_string(), s.period_end.to_string()), ("2026-03-01".to_string(), "2026-03-31".to_string()));
        assert_eq!((s.opening_cents, s.closing_cents, s.credits_cents, s.debits_cents), (100_000, 117_513, 25_013, -7_500));
        assert_eq!(s.lines.len(), 4);
        let first = &s.lines[0];
        assert_eq!((first.kind.as_str(), first.amount_cents, first.balance_cents), ("Debit Card Purchase", -2_500, 97_500));
        assert_eq!(first.details, "510000 HOSTCO*SERVERS HOSTCO.EXAMPLE US XXXXXXXXXXXX0000");
        assert_eq!(first.reference.as_deref(), Some("1111"));
        let interest = &s.lines[3];
        assert_eq!((interest.kind.as_str(), interest.details.as_str(), interest.reference.as_deref(), interest.amount_cents), ("Interest Deposit", "", Some("4444"), 13));
        // Keyed like the bank's export of the same line, so the two never double up.
        assert_eq!(first.as_row().dedup_key, sha(&["id", "1111"]));
        assert_eq!(first.as_row().description, "Debit Card Purchase 510000 HOSTCO*SERVERS HOSTCO.EXAMPLE US XXXXXXXXXXXX0000");
    }

    #[test]
    fn a_misread_missing_or_extra_line_is_caught() {
        // A digit read wrong.
        let wrong = SAMPLE.replace(" -$25.00 $975.00", " -$25.20 $975.00");
        let problems = check(&read(&wrong).unwrap());
        assert!(problems.iter().any(|p| p.contains("line 1") && p.contains("should be 974.80")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("money out adds up to")), "{problems:?}");

        // A line dropped.
        let dropped = SAMPLE.replace("03/18/2026 Debit Card Purchase\n\n510000 TOOLS INC 1 MAIN STREET\n\nID 000003333\n -$50.00 $1,175.00\n", "");
        let problems = check(&read(&dropped).unwrap());
        assert!(problems.iter().any(|p| p.contains("line 3") && p.contains("balance after it")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("money out adds up to -25.00")), "{problems:?}");

        // A line that is not on the statement.
        let mut invented = read(SAMPLE).unwrap();
        invented.lines.insert(1, StatementLine { date: invented.lines[0].date, printed_date: invented.lines[0].date, kind: "Fee".into(), details: String::new(), reference: None, amount_cents: -100, balance_cents: 97_400 });
        assert!(!check(&invented).is_empty());

        // The same line twice.
        let mut doubled = read(SAMPLE).unwrap();
        doubled.lines.push(doubled.lines[3].clone());
        assert!(check(&doubled).iter().any(|p| p.contains("appears twice")));
    }

    #[test]
    fn a_layout_that_is_not_understood_is_refused() {
        assert!(read("Some other bank\nBalance 10.00").unwrap_err().to_string().contains("no fixed reader"));
        let cut = SAMPLE.replace("ID 000001111\n -$25.00 $975.00\n", "");
        assert!(read(&cut).unwrap_err().to_string().contains("has no amount"));
        let no_total = SAMPLE.replace("Total Credits This Period $250.13", "");
        assert!(read(&no_total).unwrap_err().to_string().contains("total credits"));
    }

    /// A statement no fixed reader knows: dates without a year, money in and money out apart, no balance per line.
    const OTHER_BANK: &str = "
First Example Bank   Member FDIC
Business Checking   Account ending 4410
March 1, 2026 through March 31, 2026
Beginning Balance $1,000.00
Deposits and Additions 270.13
Electronic Withdrawals -95.00
Ending Balance $1,175.13
DEPOSITS AND ADDITIONS
03/09 Payco Transfer 250.00
03/20 Refund Hostco 20.00
03/31 Interest .13
ELECTRONIC WITHDRAWALS
03/02 Card Purchase Hostco Servers 20.00
03/05 Card Purchase Toolco 25.00
03/18 Card Purchase Tools Inc 50.00
";

    fn day(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, day).unwrap()
    }

    fn other_bank() -> StatementReading {
        let line = |m, d, description: &str, amount_cents| ReadLine { date: day(m, d), description: description.into(), amount_cents, balance_cents: None };
        StatementReading {
            document_id: 1,
            bank_account_id: 1,
            issuer: "First Example Bank".into(),
            account_ending: Some("4410".into()),
            period_start: day(3, 1),
            period_end: day(3, 31),
            opening_cents: 100_000,
            closing_cents: 117_513,
            money_in_cents: Some(27_013),
            money_out_cents: Some(-9_500),
            lines: vec![
                line(3, 9, "Payco Transfer", 25_000),
                line(3, 20, "Refund Hostco", 2_000),
                line(3, 31, "Interest", 13),
                line(3, 2, "Card Purchase Hostco Servers", -2_000),
                line(3, 5, "Card Purchase Toolco", -2_500),
                line(3, 18, "Card Purchase Tools Inc", -5_000),
            ],
        }
    }

    #[test]
    fn a_reading_that_agrees_with_the_document_passes() {
        let reading = other_bank();
        assert_eq!(reading.check(OTHER_BANK, false), Vec::<String>::new());
        assert_eq!(reading.unused_amounts(OTHER_BANK), Vec::<i64>::new());
        // Put in date order, with the balance worked out where none is printed.
        let s = reading.statement();
        assert_eq!(s.lines.iter().map(|l| (l.date, l.balance_cents)).collect::<Vec<_>>()[..2], [(day(3, 2), 98_000), (day(3, 5), 95_500)]);
        assert_eq!(s.lines.last().unwrap().balance_cents, 117_513);
        assert_eq!(s.reader, ASSISTANT);
    }

    #[test]
    fn a_reading_that_says_what_the_document_does_not_is_refused() {
        let refused = |change: fn(&mut StatementReading), expected: &str| {
            let mut reading = other_bank();
            change(&mut reading);
            let problems = reading.check(OTHER_BANK, false);
            assert!(problems.iter().any(|p| p.contains(expected)), "{expected:?} not in {problems:?}");
        };
        refused(|r| r.lines[0].amount_cents = 25_100, "not printed on the statement");
        refused(|r| r.lines[0].amount_cents = 25_100, "the lines end at");
        refused(|r| r.lines[3].date = day(3, 3), "this date is not printed");
        refused(|r| r.lines[3].description = "Card Purchase Acme Servers".into(), "does not say \"Acme\"");
        refused(|r| r.lines[3].description = " ".into(), "has no description");
        refused(|r| drop(r.lines.pop()), "money out adds up to");
        refused(|r| r.closing_cents = 117_500, "closing balance of 1175.00 is not printed");
        refused(|r| r.money_in_cents = Some(27_000), "total of money in");
        refused(|r| r.lines[2].amount_cents = 0, "moves no money");
        refused(|r| r.issuer = String::new(), "the bank's name is missing");
        // A year read wrong moves every line and still adds up.
        refused(
            |r| {
                let back = |d: NaiveDate| d.with_year(2025).unwrap();
                (r.period_start, r.period_end) = (back(r.period_start), back(r.period_end));
                r.lines.iter_mut().for_each(|l| l.date = back(l.date));
            },
            "the year 2025 is not printed",
        );
        // Two invented lines that cancel out add up, but the statement does not print them.
        refused(
            |r| {
                for amount_cents in [2_500, -2_500] {
                    r.lines.push(ReadLine { date: day(3, 5), description: "Card Purchase Toolco".into(), amount_cents, balance_cents: None });
                }
                (r.money_in_cents, r.money_out_cents) = (None, None);
            },
            "more often than the statement prints it",
        );
    }

    #[test]
    fn lines_left_out_that_cancel_are_named_as_unused() {
        let mut reading = other_bank();
        reading.lines.retain(|l| l.amount_cents.abs() != 2_000);
        (reading.money_in_cents, reading.money_out_cents) = (None, None);
        assert_eq!(reading.check(OTHER_BANK, false), Vec::<String>::new(), "it still adds up");
        // The two lines, and the printed totals that would have caught them.
        assert_eq!(reading.unused_amounts(OTHER_BANK), [2_000, 9_500, 27_013]);
    }

    #[test]
    fn a_balance_with_the_wrong_sign_is_refused() {
        let card = "Example Card Services 2026\nPrevious Balance $500.00\nNew Balance $620.00\n03/02 Hostco $120.00\n";
        let mut reading = StatementReading {
            lines: vec![ReadLine { date: day(3, 2), description: "Hostco".into(), amount_cents: -12_000, balance_cents: None }],
            issuer: "Example Card Services".into(),
            opening_cents: -50_000,
            closing_cents: -62_000,
            money_in_cents: None,
            money_out_cents: None,
            ..other_bank()
        };
        assert_eq!(reading.check(card, true), Vec::<String>::new());
        assert!(reading.check(card, false).iter().any(|p| p.contains("without a minus")), "a bank account that is not overdrawn");
        // Every sign turned around adds up too.
        (reading.opening_cents, reading.closing_cents) = (50_000, 62_000);
        reading.lines[0].amount_cents = 12_000;
        assert!(reading.check(card, true).iter().any(|p| p.contains("what is owed is a negative balance")));
        assert_eq!(reading.check(&card.replace("$500.00", "$500.00 CR").replace("$620.00", "-$620.00"), true), Vec::<String>::new());
    }

    #[test]
    fn a_card_purchase_from_before_the_period_counts_from_its_first_day() {
        let card = "Example Card Services 2026\nPrevious Balance $500.00\nNew Balance $620.00\n02/27 Hostco $120.00\n";
        let reading = StatementReading {
            lines: vec![ReadLine { date: day(2, 27), description: "Hostco".into(), amount_cents: -12_000, balance_cents: None }],
            issuer: "Example Card Services".into(),
            opening_cents: -50_000,
            closing_cents: -62_000,
            money_in_cents: None,
            money_out_cents: None,
            ..other_bank()
        };
        assert_eq!(reading.check(card, true), Vec::<String>::new());
        let line = &reading.statement().lines[0];
        assert_eq!((line.date, line.printed_date), (day(3, 1), day(2, 27)));
        assert!(reading.check(card, false).iter().any(|p| p.contains("before the statement period")));
    }

    #[test]
    fn printed_balances_hold_a_reading_to_their_order() {
        let mut reading = other_bank();
        reading.lines.sort_by_key(|l| l.date);
        for (line, balance) in reading.lines.iter_mut().zip([98_000, 95_500, 120_500, 115_500, 117_500, 117_513]) {
            line.balance_cents = Some(balance);
        }
        assert_eq!(reading.check(OTHER_BANK, false), Vec::<String>::new());
        reading.lines[1].balance_cents = Some(95_000);
        assert!(reading.check(OTHER_BANK, false).iter().any(|p| p.contains("the balance after it should be")));
    }

    #[test]
    fn days_are_found_however_they_are_printed() {
        let days = month_days("03/02 4-5-26 2026-06-07 Aug 9 10 September 11Oct Jan02 $12.50 13/45");
        assert_eq!(days.into_iter().filter(|d| [(3, 2), (4, 5), (6, 7), (8, 9), (9, 10), (10, 11), (1, 2)].contains(d)).count(), 7);
        assert!(!month_days("$12.50 and 100/200").contains(&(12, 5)));
    }

    #[test]
    fn two_lines_alike_in_everything_stay_two() {
        let mut reading = other_bank();
        // 50 in, 50 out, 50 in again: the first and the last end on the same balance.
        reading.lines = [5_000, -5_000, 5_000].map(|amount_cents| ReadLine { date: day(3, 5), description: "Transfer".into(), amount_cents, balance_cents: None }).into();
        let keys: std::collections::HashSet<String> = reading.statement().rows().into_iter().map(|r| r.dedup_key).collect();
        assert_eq!(keys.len(), 3);
    }

    fn listed(day_of_march: u32, amount_cents: i64, text: &str) -> Listed {
        Listed { date: day(3, day_of_march), other_date: None, amount_cents, text: text.into() }
    }

    #[test]
    fn lines_without_a_number_are_paired_by_day_then_by_what_is_near() {
        let pair = |these: &[Listed], those: &[Listed]| pair_lines(these, those);
        // The same amount twice in a day goes to who it names; other days do not interfere.
        let ours = [listed(5, -2_000, "Hostco Servers"), listed(5, -2_000, "Toolco"), listed(6, -2_000, "Hostco Servers")];
        let theirs = [listed(6, -2_000, "CARD PURCHASE"), listed(5, -2_000, "CARD TOOLCO"), listed(5, -2_000, "CARD HOSTCO")];
        assert_eq!(pair(&ours, &theirs), Pairing { paired: vec![Some(2), Some(1), Some(0)], unclear: vec![] });
        // One list dates everything a day later.
        assert_eq!(pair(&[listed(9, 100, ""), listed(20, 100, "")], &[listed(21, 100, ""), listed(10, 100, "")]).paired, [Some(1), Some(0)]);
        // Another amount, or too far apart, is another line.
        assert_eq!(pair(&[listed(9, 100, ""), listed(9, 200, "")], &[listed(13, 100, ""), listed(9, -200, "")]), Pairing { paired: vec![None, None], unclear: vec![] });
    }

    #[test]
    fn a_line_that_could_be_two_others_is_not_guessed() {
        let two = [listed(3, 100, ""), listed(7, 100, "")];
        assert_eq!(pair_lines(&[listed(5, 100, "")], &two), Pairing { paired: vec![None], unclear: vec![0] });
        assert_eq!(pair_lines(&two, &[listed(5, 100, "")]), Pairing { paired: vec![None, None], unclear: vec![0, 1] });
    }

    #[test]
    fn money_is_read_strictly() {
        assert_eq!((money("$1,234.56"), money("-$0.30"), money("$0.13")), (Some(123_456), Some(-30), Some(13)));
        assert_eq!((money("1.00"), money("$1.0"), money("$1.000"), money("$a.00"), money("$.50")), (None, None, None, None, None));
        assert_eq!(normal_reference("'009001234567890"), "9001234567890");
    }
}
