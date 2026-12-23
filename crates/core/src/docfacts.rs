//! What can be told about a document from its text by fixed rules: whether it is a financial
//! document at all, what kind, and which amounts, dates and names it carries.
//!
//! Vendors lay their PDFs out so differently that picking "the total" by rule is a guess, and is
//! stored as one. Matching does not rely on it: a document supports a payment when the payment's
//! amount is printed in it, one of its dates is near the payment's, and the payee's name is in it.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::DocumentKind;

/// Whether a file belongs in the books' documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Financial {
    Yes,
    No,
    /// The text does not say either way, or there is no text: someone has to look.
    Unclear,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Facts {
    /// Every amount printed in the document, in cents, without sign.
    pub amounts: BTreeSet<i64>,
    /// Every full date printed in it.
    pub dates: BTreeSet<NaiveDate>,
    /// The total, when a line of the document names it as one. A guess is not recorded here.
    #[serde(default)]
    pub total_cents: Option<i64>,
    /// For a vendor's statement, the balance it ends with: what the next payment to the vendor settles.
    #[serde(default)]
    pub closing_cents: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reading {
    pub financial: Financial,
    /// Why, in a few words, for the person whose file was turned away.
    pub reason: String,
    pub kind: DocumentKind,
    pub facts: Facts,
    /// Best guesses, to be corrected by whoever knows better.
    pub counterparty: Option<String>,
    pub document_date: Option<NaiveDate>,
    pub total_cents: Option<i64>,
    /// It says that nothing was due, so there is no payment to look for. Only when that is certain.
    pub nothing_due: bool,
}

/// Text with everything but letters and digits removed, in lower case. Some PDFs break words apart
/// ("Recei pt", "Jul y 27"); in this form they read the same as any other.
pub fn squeeze(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

pub(crate) const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

fn plausible(year: i32) -> bool {
    (1990..=2100).contains(&year)
}

/// Dates written with a month name ("Mar 31, 2026", "June 02, 2026", "31 March 2026"), found in the
/// text with spaces and punctuation removed so that broken words do not hide them.
fn named_dates(text: &str, out: &mut BTreeSet<NaiveDate>) {
    let squeezed: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let digits = |from: usize, most: usize| -> (u32, usize) {
        let mut value = 0u32;
        let mut used = 0;
        while used < most && from + used < squeezed.len() && squeezed[from + used].is_ascii_digit() {
            value = value * 10 + squeezed[from + used].to_digit(10).unwrap_or(0);
            used += 1;
        }
        (value, used)
    };
    let starts = |at: usize, word: &str| word.chars().enumerate().all(|(i, c)| squeezed.get(at + i) == Some(&c));
    for at in 0..squeezed.len() {
        for (index, month) in MONTHS.iter().enumerate() {
            let length = if starts(at, month) {
                month.len()
            } else if starts(at, &month[..3]) && !squeezed.get(at + 3).is_some_and(|c| c.is_alphabetic()) {
                3
            } else {
                continue;
            };
            let after = at + length;
            // Month day, year.
            for day_digits in [2, 1] {
                let (day, used) = digits(after, day_digits);
                if used != day_digits {
                    continue;
                }
                let (year, year_used) = digits(after + used, 4);
                // With the spaces gone, whatever follows the year may be a digit of something else.
                if year_used == 4 && plausible(year as i32) {
                    if let Some(date) = NaiveDate::from_ymd_opt(year as i32, index as u32 + 1, day) {
                        out.insert(date);
                        break;
                    }
                }
            }
            // Day month year.
            let (year, year_used) = digits(after, 4);
            if year_used == 4 && plausible(year as i32) {
                for day_digits in [2usize, 1] {
                    if at < day_digits || (at > day_digits && squeezed[at - day_digits - 1].is_ascii_digit()) {
                        continue;
                    }
                    let (day, used) = digits(at - day_digits, day_digits);
                    if used == day_digits {
                        if let Some(date) = NaiveDate::from_ymd_opt(year as i32, index as u32 + 1, day) {
                            out.insert(date);
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Dates written in figures: 03/09/2026 (month first, as US documents do) and 2026-03-09.
fn numeric_dates(text: &str, out: &mut BTreeSet<NaiveDate>) {
    for token in text.split(|c: char| !(c.is_ascii_digit() || c == '/' || c == '-' || c == '.')) {
        let token = token.trim_matches(|c| c == '.' || c == '-' || c == '/');
        for separator in ['/', '-', '.'] {
            let parts: Vec<&str> = token.split(separator).collect();
            let [a, b, c] = parts.as_slice() else { continue };
            let (Ok(a), Ok(b), Ok(c)) = (a.parse::<u32>(), b.parse::<u32>(), c.parse::<u32>()) else { continue };
            let found = if parts[0].len() == 4 && plausible(a as i32) {
                NaiveDate::from_ymd_opt(a as i32, b, c)
            } else if parts[2].len() == 4 && plausible(c as i32) && separator == '/' {
                NaiveDate::from_ymd_opt(c as i32, a, b)
            } else {
                None
            };
            if let Some(date) = found {
                out.insert(date);
            }
        }
    }
}

/// Amounts with two decimals, such as $1,234.56, 60.50 and -$0.30. Percentages are left out.
fn amounts_in(text: &str) -> Vec<i64> {
    amounts_at(&text.chars().collect::<Vec<char>>()).into_iter().map(|(_, _, cents)| cents).collect()
}

/// The same with where each begins and ends.
pub(crate) fn amounts_at(chars: &[char]) -> Vec<(usize, usize, i64)> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() || (i > 0 && (chars[i - 1].is_ascii_digit() || chars[i - 1] == '.' || chars[i - 1] == ',' || chars[i - 1].is_alphabetic())) {
            i += 1;
            continue;
        }
        let mut whole: i64 = 0;
        let mut j = i;
        let mut sane = true;
        while j < chars.len() && (chars[j].is_ascii_digit() || (chars[j] == ',' && chars.get(j + 1).is_some_and(char::is_ascii_digit))) {
            if let Some(d) = chars[j].to_digit(10) {
                whole = match whole.checked_mul(10).and_then(|w| w.checked_add(d as i64)) {
                    Some(w) => w,
                    None => {
                        sane = false;
                        break;
                    }
                };
            }
            j += 1;
        }
        let decimals = chars.get(j) == Some(&'.') && chars.get(j + 1).is_some_and(char::is_ascii_digit) && chars.get(j + 2).is_some_and(char::is_ascii_digit);
        let ends = !chars.get(j + 3).is_some_and(|c| c.is_ascii_digit() || *c == '%' || *c == '/');
        if sane && decimals && ends && whole < 100_000_000 {
            let cents = chars[j + 1].to_digit(10).unwrap_or(0) as i64 * 10 + chars[j + 2].to_digit(10).unwrap_or(0) as i64;
            found.push((i, j + 3, whole * 100 + cents));
            i = j + 3;
        } else {
            i = j.max(i + 1);
        }
    }
    found
}

const SUFFIXES: [&str; 12] = ["llc", "inc", "corporation", "corp", "ltd", "gmbh", "pbc", "limited", "plc", "sas", "bv", "co"];

/// A short line that reads as a name, such as "Google Cloud" or "Hostco Ads", whose first word the document keeps
/// coming back to (in its text or its web addresses). For documents that never print the sender's legal name.
fn brand_named(text: &str, own_name: &str) -> Option<String> {
    let squeezed = squeeze(text);
    let own = squeeze(own_name);
    let mut best: Option<(usize, String)> = None;
    for line in text.lines().take(80) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() || words.len() > 3 || !words.iter().all(|w| w.chars().all(char::is_alphabetic) && w.chars().next().is_some_and(char::is_uppercase)) {
            continue;
        }
        let first = words[0].to_lowercase();
        if first.chars().count() < 4 || COMMON.contains(&first.as_str()) || own.contains(&first) {
            continue;
        }
        let times = squeezed.matches(first.as_str()).count();
        if times >= 3 && best.as_ref().is_none_or(|(most, _)| times > *most) {
            best = Some((times, words.join(" ")));
        }
    }
    best.map(|(_, name)| name)
}

/// A short line that reads as a name and has a word beginning with `word`, such as "Google Ads" for "goog". For naming
/// the sender once a payment to it is known, where the document itself never prints a legal name.
pub fn name_line(text: &str, word: &str) -> Option<String> {
    let word = word.to_lowercase();
    text.lines().take(120).find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let reads_as_name = !words.is_empty() && words.len() <= 3 && words.iter().all(|w| w.chars().all(char::is_alphabetic) && w.chars().next().is_some_and(char::is_uppercase));
        (word.chars().count() >= 4 && reads_as_name && words.iter().any(|w| w.to_lowercase().starts_with(&word))).then(|| words.join(" "))
    })
}

/// A line that names a company, such as "Google LLC" or "GitHub, Inc.", that is not the books' own.
fn company_named(text: &str, own_name: &str) -> Option<String> {
    let own = squeeze(own_name);
    let own_stem: String = own.trim_end_matches(|c: char| !c.is_alphabetic()).to_string();
    for line in text.lines().take(80) {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.len() < 4 || line.len() > 70 {
            continue;
        }
        let words: Vec<String> = line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
        let Some(position) = words.iter().position(|w| SUFFIXES.contains(&w.as_str())) else { continue };
        if position == 0 {
            continue;
        }
        let squeezed = squeeze(&line);
        let lower = line.to_lowercase();
        if (!own_stem.is_empty() && (squeezed.contains(&own_stem) || own_stem.contains(&squeezed))) || lower.contains("processed by") || lower.contains("offered by") {
            continue;
        }
        // Keep the name up to and including its suffix.
        let mut end = 0;
        let mut seen = 0;
        let mut in_word = false;
        for (index, c) in line.char_indices() {
            if c.is_alphanumeric() {
                if !in_word {
                    in_word = true;
                }
                end = index + c.len_utf8();
            } else if in_word {
                in_word = false;
                seen += 1;
                if seen > position {
                    break;
                }
            }
            if seen > position {
                break;
            }
        }
        let name = mend(line[..end.min(line.len())].trim());
        if name.chars().filter(|c| c.is_alphabetic()).count() >= 4 {
            return Some(name);
        }
    }
    None
}

/// Joins a name that a PDF broke apart ("Cl oudfl are, Inc"): a piece that starts in lower case and is
/// not a small word of its own belongs to the word before it.
fn mend(name: &str) -> String {
    const SMALL: [&str; 14] = ["of", "and", "the", "de", "for", "la", "del", "van", "von", "da", "di", "du", "le", "el"];
    let mut out = String::new();
    for piece in name.split(' ').filter(|p| !p.is_empty()) {
        let joins = piece.chars().next().is_some_and(char::is_lowercase)
            && !SMALL.contains(&piece.trim_matches(|c: char| !c.is_alphabetic()))
            && out.chars().last().is_some_and(char::is_alphabetic)
            && out.contains(char::is_uppercase);
        if !out.is_empty() && !joins {
            out.push(' ');
        }
        out.push_str(piece);
    }
    out
}

/// A guess at the total when no line names one: a total is usually printed more than once (on the first page,
/// in the summary), and is the largest amount that is. Failing that, the largest amount.
/// The balance a vendor's statement ends with. It is read from the line that names it; where the statement prints its
/// labels in one column and its figures in another, it is the last figure of the summary column, as the ending balance
/// is the last line of a summary.
fn closing_balance(text: &str) -> Option<i64> {
    let names_it = |key: &str| key.contains("endingbalance") || key.contains("closingbalance") || key.contains("balancedue") || key.contains("newbalance");
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let label = lines.iter().position(|l| names_it(&squeeze(l)))?;
    if let Some(amount) = amounts_in(lines[label]).last() {
        return Some(*amount);
    }
    // A line holding one amount and no words.
    let figure = |line: &str| {
        let found = amounts_in(line);
        (found.len() == 1 && !line.chars().any(char::is_alphabetic)).then(|| found[0])
    };
    let mut best: &[&str] = &[];
    let mut start = 0;
    for i in 0..=lines.len() {
        if i == lines.len() || figure(lines[i]).is_none() {
            if i - start > best.len() {
                best = &lines[start..i];
            }
            start = i + 1;
        }
    }
    if best.len() < 3 {
        return None;
    }
    best.last().and_then(|l| figure(l))
}

/// Whether a document says that nothing was to be paid: a free month, a plan within its free allowance, or a bill that
/// credits covered. An invoice paid in full also ends with "Amount due $0.00", and that one does have a payment, so
/// anything that speaks of one, or a total that is not accounted for, leaves the question open.
fn nothing_due(text: &str, squeezed: &str) -> bool {
    let printed = amounts_in(text);
    if !printed.is_empty() && printed.iter().all(|a| *a == 0) {
        return true;
    }
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // The figures a label names: on its line, or alone on the next one.
    let figures = |at: usize| -> Vec<i64> {
        let mut found = amounts_in(lines[at]);
        if found.is_empty() {
            found = lines.get(at + 1).filter(|next| !next.chars().any(|c| c.is_alphabetic()) || next.len() <= 12).map(|next| amounts_in(next)).unwrap_or_default();
        }
        found
    };
    let (mut totals, mut dues, mut credits) = (Vec::new(), Vec::new(), Vec::new());
    let mut unread = false;
    for (at, line) in lines.iter().enumerate() {
        let key = squeeze(line);
        if key.contains("credit") || key.contains("discount") || key.contains("saving") || key.contains("allowance") {
            credits.extend(figures(at));
        } else if key.contains("amountdue") || key.contains("balancedue") || key.contains("totaldue") {
            // Also said in passing: "you will be charged for any amount due".
            dues.extend(figures(at));
        } else if key.contains("total") && !key.contains("subtotal") && !key.contains("before") {
            // Tax or shipping can be nothing on a bill that is not.
            let part = ["tax", "vat", "gst", "shipping"].iter().any(|w| key.contains(w)) && !key.contains("incl");
            let found = figures(at);
            unread |= found.is_empty();
            if !part {
                totals.extend(found);
            }
        }
    }
    let zero = |of: &[i64]| !of.is_empty() && of.iter().all(|a| *a == 0);
    if (!totals.is_empty() && !zero(&totals)) || (!dues.is_empty() && !zero(&dues)) {
        // A bill for something, that credits covered whole.
        let total = totals.iter().copied().max().unwrap_or(0);
        return zero(&dues) && total > 0 && credits.contains(&total) && !speaks_of_payment(squeezed);
    }
    if zero(&totals) {
        return !unread || zero(&dues);
    }
    // Only the amount due is named. A real charge is printed more than once: on its line, and in a sum.
    let charged = printed.iter().any(|a| *a > 0 && printed.iter().filter(|b| *b == a).count() > 1);
    zero(&dues) && !unread && !charged && !speaks_of_payment(squeezed)
}

fn speaks_of_payment(squeezed: &str) -> bool {
    let without = squeezed.replace("prepaid", "").replace("unpaid", "");
    without.contains("paid") || without.contains("paymentreceived") || without.contains("charged") || without.contains("yourpayment")
}

fn likely_total(values: &[i64]) -> Option<i64> {
    let mut counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    for v in values.iter().filter(|v| **v > 0) {
        *counts.entry(*v).or_default() += 1;
    }
    counts.iter().filter(|(_, count)| **count >= 2).map(|(value, _)| *value).max().or_else(|| counts.keys().copied().max())
}

/// Whether the text is a bank's or card issuer's statement of an account. A vendor's statement also has balances to begin and
/// end with, so it takes words that only a bank uses.
fn reads_as_bank_statement(squeezed: &str) -> bool {
    let has_one = |words: &[&str]| words.iter().any(|w| squeezed.contains(w));
    let banking = [
        "memberfdic", "ncua", "withdrawals", "depositsandadditions", "depositsandother", "electronicdeposits", "checkspaid", "dailybalance", "dailyledgerbalance", "overdraft",
        "annualpercentageyield", "routingnumber", "debitcardpurchase", "atmwithdrawal", "atmfee", "minimumpaymentdue", "creditlimit", "creditaccesslimit", "cashadvance", "paymentsandcredits", "purchasesandadjustments",
    ];
    !squeezed.contains("thisisnotabill")
        && has_one(&["beginningbalance", "openingbalance", "previousbalance", "startingbalance", "balanceforward", "balancelaststatement"])
        && has_one(&["endingbalance", "closingbalance", "newbalance", "balancethisstatement"])
        && banking.iter().filter(|w| squeezed.contains(**w)).count() >= 2
}

/// Reads what the rules can from a document's text. `own_name` is the company the books belong to,
/// so that it is not mistaken for the sender.
pub fn read(text: Option<&str>, own_name: &str, today: NaiveDate) -> Reading {
    let undecided = |reason: &str| Reading {
        financial: Financial::Unclear,
        reason: reason.to_string(),
        kind: DocumentKind::Other,
        facts: Facts::default(),
        counterparty: None,
        document_date: None,
        total_cents: None,
        nothing_due: false,
    };
    let Some(text) = text else { return undecided("the file has no text that can be read directly, as with a scan or a photo") };
    let squeezed = squeeze(text);
    if squeezed.chars().filter(|c| c.is_alphabetic()).count() < 40 {
        return undecided("the file has too little readable text to tell what it is");
    }

    let all_amounts = amounts_in(text);
    let mut dates = BTreeSet::new();
    named_dates(text, &mut dates);
    numeric_dates(text, &mut dates);
    // A date far in the future is a misreading, not a date.
    dates.retain(|d| d.year() <= today.year() + 1);
    let mut facts = Facts { amounts: all_amounts.iter().copied().filter(|a| *a > 0).collect(), dates, total_cents: None, closing_cents: None };

    let has = |word: &str| squeezed.contains(word);
    let signs = ["invoice", "receipt", "statement", "total", "subtotal", "amountdue", "balance", "paid", "payment", "billto", "tax", "amount", "charge", "refund", "order"];
    let hits = signs.iter().filter(|w| has(w)).count();
    let known_layout = crate::statements::READERS.iter().any(|r| r.recognizes(text));
    let bank_statement = known_layout || reads_as_bank_statement(&squeezed);

    let free = !bank_statement && hits >= 2 && nothing_due(text, &squeezed);

    let position = |word: &str| squeezed.find(word);
    let first = [("receipt", DocumentKind::Receipt), ("invoice", DocumentKind::Invoice), ("statement", DocumentKind::BillingStatement)]
        .into_iter()
        .filter_map(|(word, kind)| position(word).map(|at| (at, kind)))
        .min_by_key(|(at, _)| *at)
        .map(|(_, kind)| kind);
    let kind = if bank_statement {
        DocumentKind::Statement
    } else if has("thisisnotabill") {
        DocumentKind::BillingStatement
    } else if has("form1099") || has("formw2") || has("form1120") || has("franchisetaxboard") || has("internalrevenueservice") {
        DocumentKind::Tax
    } else {
        first.unwrap_or(DocumentKind::Other)
    };

    let (financial, reason) = if bank_statement {
        (Financial::Yes, if known_layout { "a bank statement in a known layout" } else { "a bank statement in a layout the fixed readers do not know" }.to_string())
    } else if free && kind != DocumentKind::Other {
        (Financial::Yes, format!("it reads as {} on which nothing was due", kind.as_str().replace('_', " ")))
    } else if facts.amounts.is_empty() && hits < 2 {
        (Financial::No, "it shows no amounts of money and none of the words a bill, receipt or statement would use".to_string())
    } else if facts.amounts.is_empty() || hits < 2 || (kind == DocumentKind::Other && hits < 4) {
        (Financial::Unclear, "it mentions money but does not read like an invoice, receipt or statement".to_string())
    } else {
        (Financial::Yes, format!("it reads as {} with {} amount(s) and {} date(s)", kind.as_str().replace('_', " "), facts.amounts.len(), facts.dates.len()))
    };

    // The total: an amount on a line that calls itself one; failing that, the amount printed most often.
    let mut labelled = Vec::new();
    let mut labelled_date = None;
    for line in text.lines() {
        let key = squeeze(line);
        let names_total = (key.contains("total") && !key.contains("subtotal")) || key.contains("amountdue") || key.contains("amountpaid") || key.starts_with("paid") || key.contains("dueon");
        // A total before a discount, or of the discount itself, is not what was paid.
        if names_total && !key.contains("discount") && !key.contains("before") && !key.contains("credit") && !key.contains("saving") {
            labelled.extend(amounts_in(line).into_iter().filter(|a| *a > 0));
        }
        let names_date = key.contains("invoicedate") || key.contains("datepaid") || key.contains("issuedate") || key.contains("receiptdate") || key.contains("dateofissue") || (key.starts_with("date") && !key.starts_with("dated"));
        if labelled_date.is_none() && names_date {
            let mut on_line = BTreeSet::new();
            named_dates(line, &mut on_line);
            numeric_dates(line, &mut on_line);
            labelled_date = on_line.into_iter().next();
        }
    }
    // A statement of an account has many totals and no one amount paid.
    if kind != DocumentKind::BillingStatement && kind != DocumentKind::Statement {
        facts.total_cents = labelled.iter().copied().max();
    }
    if kind == DocumentKind::BillingStatement {
        facts.closing_cents = closing_balance(text);
    }
    // For a vendor's statement no one figure is "the total": it lists balances, activity and payments.
    let total_cents = facts.total_cents.or(free.then_some(0)).or_else(|| if kind == DocumentKind::BillingStatement { None } else { likely_total(&all_amounts) });
    let document_date = labelled_date.or_else(|| facts.dates.iter().copied().filter(|d| *d <= today).max()).or_else(|| facts.dates.iter().copied().max());

    // The companies on a bank statement are mostly those its lines name. Its bank is named above the first amount.
    let above = text.lines().take_while(|l| amounts_in(l).is_empty()).collect::<Vec<_>>().join("\n");
    let counterparty = if bank_statement && !known_layout { company_named(&above, own_name) } else { company_named(text, own_name).or_else(|| brand_named(text, own_name)) };

    Reading { financial, reason, kind, counterparty, document_date, total_cents, nothing_due: free, facts }
}

/// Words in a bank line that say nothing about who was paid.
const COMMON: [&str; 67] = [
    "debit", "card", "purchase", "online", "transfer", "payment", "credit", "external", "american", "express", "street", "address", "bank", "america",
    "chase", "jpmorgan", "wells", "fargo", "united", "states", "francisco", "california", "avaicc", "from", "with", "deposit", "withdrawal", "check",
    "payout", "interest", "monthly", "charge", "invoice", "receipt", "total", "amount", "paid", "date", "number", "account", "service", "services",
    "billing", "customer", "franciscocaus", "info", "expense", "journal", "entry", "sales", "name", "description", "link", "bill", "refund", "fees",
    "purchases", "subscription", "payments", "transfers", "received", "balance", "statement", "company", "business", "monthly", "online",
];

/// The words of a bank line or memo that could name the payee: letters only, four or more, not generic.
pub fn name_words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 4 && !COMMON.contains(&w.as_str()) && w.chars().any(|c| !w.starts_with(c)))
        .collect()
}

/// Numbers of invoices, receipts and orders quoted in a record's text as `#G100000001`: long enough,
/// and with a digit, that finding one in a document is no accident.
pub fn references(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c.is_whitespace() || c == '|' || c == ',' || c == ';')
        .filter_map(|token| token.strip_prefix('#'))
        .map(squeeze)
        .filter(|r| r.chars().count() >= 6 && r.chars().any(|c| c.is_ascii_digit()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
    const TODAY: (i32, u32, u32) = (2026, 12, 20);
    fn reading(text: &str) -> Reading {
        read(Some(text), "Acme Inc", day(TODAY.0, TODAY.1, TODAY.2))
    }

    #[test]
    fn an_invoice_with_labels_and_values_apart() {
        let text = "Page 1 of 2\nInvoice\nInvoice number: 1234567890\n....1234567890\n....Mar 31, 2026\nDetails\nInvoice date\n $18.00\nHostco Workspace\nTotal in USD\n $18.00\n$0.00\n$18.00\nSummary for Mar 1, 2026 - Mar 31, 2026\nSubtotal in USD\nTax (0%)\n Hostco LLC\n1600 Main Pkwy\nBill to\nAcme Inc\nYou will be automatically charged for any amount due.";
        let r = reading(text);
        assert_eq!((r.financial, r.kind), (Financial::Yes, DocumentKind::Invoice), "{}", r.reason);
        assert_eq!(r.facts.amounts.iter().copied().collect::<Vec<_>>(), [1800]);
        assert_eq!(r.facts.dates.iter().copied().collect::<Vec<_>>(), [day(2026, 3, 1), day(2026, 3, 31)]);
        assert_eq!((r.total_cents, r.document_date, r.counterparty.as_deref()), (Some(1800), Some(day(2026, 3, 31)), Some("Hostco LLC")));
        // No line names the total here (labels and values are printed apart), so it is a guess and not recorded as fact.
        assert_eq!(r.facts.total_cents, None);
        let fees = text.replace(" $18.00\n$0.00\n$18.00", " $10.00\n$0.19\n$0.19\n$0.19\n$15.00").replace(" $18.00\nHostco", " $15.00\nHostco");
        assert_eq!(reading(&fees).total_cents, Some(1500), "the largest amount printed twice, not the most frequent");
    }

    #[test]
    fn a_receipt_whose_words_are_broken_apart() {
        let text = "Recei pt\nInv oi ce number AB12CD34-0006\nDate pai d Jul y 14, 2026\nModelco, PBC ( @modelco)\n100 Main Street\nBi l l to\nAcme Inc\n$20.00 pai d on Jul y  14, 2026\nDescription Qty Unit price Amount\nPro plan\nJul 14-Aug 14, 2026 1 $20.00 $20.00\nSubtotal $20.00\nTotal $20.00\nAmount pai d $20.00";
        let r = reading(text);
        assert_eq!((r.financial, r.kind), (Financial::Yes, DocumentKind::Receipt), "{}", r.reason);
        assert!(r.facts.dates.contains(&day(2026, 7, 14)) && r.facts.dates.contains(&day(2026, 8, 14)), "{:?}", r.facts.dates);
        assert_eq!((r.total_cents, r.facts.total_cents, r.document_date, r.counterparty.as_deref()), (Some(2000), Some(2000), Some(day(2026, 7, 14)), Some("Modelco, PBC")));
        // A list price, a discount and a later date printed in passing are not the total or the date.
        let discounted = reading("Invoice\nSoftco Inc.\nInvoice number: 10000000000001\nTotal:  $10.00\nDate:  Sep 15, 2026\nBill to\nAcme Inc\nPlan Lite 1 $20.00 $20.00\n50% discount, expires Dec 15, 2026 -$10.00\nPrice after discount / subtotal: $10.00\nTotal invoice: $10.00\nTotal discount for this order: -$10.00\nTotal before discount: $20.00\n");
        assert_eq!((discounted.facts.total_cents, discounted.document_date), (Some(1000), Some(day(2026, 9, 15))));
    }

    #[test]
    fn an_invoice_with_nothing_due_is_told_from_one_that_was_paid() {
        let free = |lines: &str| {
            let r = reading(&format!("Invoice\nEdgeco, Inc.\nInvoice number 4471\nInvoice date Nov 30, 2026\nBill to\nAcme Inc\n{lines}\n"));
            assert_eq!((r.financial, r.kind), (Financial::Yes, DocumentKind::Invoice), "{lines}: {}", r.reason);
            (r.nothing_due, r.total_cents)
        };
        // Unit prices and usage are printed, but nothing is asked for.
        assert_eq!(free("Bandwidth North America 1.20 GB $0.12\nSubtotal $0.00\nTotal $0.00\nAmount due $0.00"), (true, Some(0)));
        assert_eq!(free("Requests 10,000 0.00\nTotal\n$0.00"), (true, Some(0)));
        assert_eq!(free("Plan, billed yearly at 50.00 a month\nTotal tax $0.00\nAmount due (USD) $0.00"), (true, Some(0)));
        assert!(free("Usage $50.00\nTotal usage $50.00\nTrial credit applied -$50.00\nAmount due $0.00").0, "credits covered it");
        // These have, or may have, a payment.
        assert_eq!(free("Pro plan $20.00\nTotal $20.00\nAmount paid $20.00\nAmount due $0.00"), (false, Some(2000)));
        assert_eq!(free("Pro plan $20.00\nInvoice total $20.00\nBalance due $0.00"), (false, Some(2000)));
        assert!(!free("Pro plan $20.00\n$20.00 paid on Nov 30, 2026\nAmount due $0.00").0);
        assert!(!free("Pro plan $20.00\nTotal tax $0.00\nTotal shipping $0.00\nAmount 20.00").0);
        assert!(!free("Pro plan 1 $20.00 $20.00\nSubtotal $20.00\nAmount due $0.00").0, "a charge, settled in some way not said");
        assert!(!free("Pro plan $20.00\nTotal in USD\nPage 1 of 2\nAmount due $0.00").0, "the total could not be read");
        assert!(!free("Usage $50.00\nTotal $50.00\nCredit applied -$20.00\nAmount due $30.00").0);
    }

    #[test]
    fn a_vendor_statement_is_not_a_bank_statement() {
        let text = "Page 1 of 3\nStatement\nTo\nAcme Inc\n....Jan 31, 2026\nStatement issue date\n $50.00\n$100.00\n-$50.00\n$100.01\nHostco Ads\nSummary for Jan 1, 2026–Jan 31, 2026\nStarting balance\nTotal payments received\nThis is not a bill.\nInvoice Date In UTC 03/09/2026 and 2026-02-01";
        let r = reading(text);
        assert_eq!((r.financial, r.kind), (Financial::Yes, DocumentKind::BillingStatement), "{}", r.reason);
        assert_eq!(r.facts.amounts.iter().copied().collect::<Vec<_>>(), [5000, 10000, 10001]);
        assert!(r.facts.dates.contains(&day(2026, 3, 9)) && r.facts.dates.contains(&day(2026, 2, 1)) && r.facts.dates.contains(&day(2026, 1, 1)), "{:?}", r.facts.dates);
    }

    #[test]
    fn a_bank_statement_in_any_layout_is_told_from_a_vendors() {
        let bank = "First Example Bank\nMember FDIC\nBusiness Checking statement\nMarch 1, 2026 through March 31, 2026\nBeginning Balance $1,000.00\nDeposits and Additions 250.00\nElectronic Withdrawals -75.00\nEnding Balance $1,175.00\nDaily ending balance\n03/05 1,250.00\n03/18 1,175.00";
        let r = reading(bank);
        assert_eq!((r.financial, r.kind, r.nothing_due), (Financial::Yes, DocumentKind::Statement, false), "{}", r.reason);
        // Whom the account paid is not whom the statement is from.
        assert_eq!(reading(&format!("{bank}\n03/18 Hostco LLC 75.00")).counterparty, None);
        assert_eq!(reading(&format!("Example Bank Inc\n{bank}\n03/18 Hostco LLC 75.00")).counterparty.as_deref(), Some("Example Bank Inc"));
        let card = "Example Card Services\nYour statement\nPrevious Balance $500.00\nPayments and Credits -$500.00\nPurchases $120.00\nNew Balance $120.00\nMinimum Payment Due $35.00\nCredit Limit $10,000.00\nPayment due date April 25, 2026";
        assert_eq!(reading(card).kind, DocumentKind::Statement);
        // A supplier's account has balances too.
        let supplier = "Hostco LLC\nCustomer statement\nAcme Inc\nOpening balance $100.00\nInvoice 1001 March 5, 2026 $50.00\nPayment received March 9, 2026 -$100.00\nClosing balance $50.00";
        assert_eq!(reading(supplier).kind, DocumentKind::BillingStatement);
    }

    #[test]
    fn what_is_not_financial_is_told_apart() {
        let letter = "Dear team, thank you for joining us at the offsite last week. The photos are attached and the next meeting will be held in the spring.";
        assert_eq!(reading(letter).financial, Financial::No);
        let vague = "Meeting notes: we discussed the budget of 1,250.00 for next quarter and agreed to revisit it at the next planning session with everyone.";
        assert_eq!(reading(vague).financial, Financial::Unclear);
        assert_eq!(read(None, "Acme Inc", day(2026, 1, 1)).financial, Financial::Unclear);
        assert_eq!(reading("x y z").financial, Financial::Unclear);
    }

    #[test]
    fn amounts_dates_and_names_are_read_strictly() {
        assert_eq!(amounts_in("Total $1,234.56 Tax (8.25%) 0.30 units -$0.30 v1.2.34 12.5 99.999 60.50"), [123456, 30, 30, 6050]);
        let mut dates = BTreeSet::new();
        named_dates("31 March 2026; Dec 1, 2025–Dec 31, 2025; May 2026; Sept 5, 2026; marching 12, 2026", &mut dates);
        assert_eq!(dates.into_iter().collect::<Vec<_>>(), [day(2025, 12, 1), day(2025, 12, 31), day(2026, 3, 31)]);
        assert_eq!(name_words("510000 FASTLY 475 BRANNAN STREET SAN FRANCISCOCAUS XXXX0000").into_iter().collect::<Vec<_>>(), ["brannan", "fastly"]);
        assert_eq!(name_words("Debit Card Purchase").len(), 0);
        assert_eq!(references("QB#107 Expense | Microsoft | #G100000001 | #8.0 #AB12CD34-0009").into_iter().collect::<Vec<_>>(), ["ab12cd340009", "g100000001"]);
        assert_eq!(mend("Cl oudfl are, Inc"), "Cloudflare, Inc");
        assert_eq!(mend("Anthropi c, PBC"), "Anthropic, PBC");
        assert_eq!(mend("Bank of America"), "Bank of America");
        assert_eq!(mend("fal - Features & Labels, Inc"), "fal - Features & Labels, Inc");
    }

    #[test]
    fn a_vendor_statement_gives_the_balance_it_ends_with() {
        let columns = "Statement\nHostco Cloud\nNov 30, 2026\n $12.00\n\n$10.20\n\n-$10.00\n\n-$12.00\n\n$0.20\n\nSummary for Nov 1, 2026 - Nov 30, 2026\nStarting balance\nTotal new activity\nTotal adjustments\nTotal payments received\nEnding balance in USD\nThis is not a bill.\nPayment received Nov 9 -12.00\n";
        let r = read(Some(columns), "Example Inc", NaiveDate::from_ymd_opt(2026, 12, 20).unwrap());
        assert_eq!((r.kind, r.facts.closing_cents, r.total_cents), (DocumentKind::BillingStatement, Some(20), None));
        assert_eq!(r.counterparty, None, "a name printed once is not taken for the sender");
        assert_eq!((name_line(columns, "host").as_deref(), name_line(columns, "summ")), (Some("Hostco Cloud"), None));
        let named = format!("{columns}Hostco Cloud usage is at console.hostco.example\n");
        assert_eq!(read(Some(&named), "Example Inc", NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()).counterparty.as_deref(), Some("Hostco Cloud"));
        let inline = "Statement\nThis is not a bill.\nNov 30, 2026\nStarting balance $5.00\nPayments -$5.00\nEnding balance $7.25\n";
        assert_eq!(read(Some(inline), "Example Inc", NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()).facts.closing_cents, Some(725));
    }
}
