//! Parses bank CSV exports into normalized rows with a stable dedup key.
//!
//! Sign convention for the result: positive means money into the account.

use std::collections::HashMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{invalid, money::parse_cents, rules::normalize, CoreError, CoreResult};

/// Column overrides and sign handling. Unset columns are detected from the header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvOptions {
    /// Set for exports that show money out as positive (typical of card statements).
    #[serde(default)]
    pub invert_sign: bool,
    #[serde(default)]
    pub date_column: Option<String>,
    #[serde(default)]
    pub description_column: Option<String>,
    #[serde(default)]
    pub amount_column: Option<String>,
    #[serde(default)]
    pub debit_column: Option<String>,
    #[serde(default)]
    pub credit_column: Option<String>,
    #[serde(default)]
    pub id_column: Option<String>,
    /// The owner's choices for a payment platform (see `platforms`). Filled in by the store, not by the caller.
    #[serde(skip)]
    pub settings: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedRow {
    pub posted_date: NaiveDate,
    pub amount_cents: i64,
    pub description: String,
    pub external_id: Option<String>,
    /// The original row, header name to cell text.
    pub raw: serde_json::Value,
    pub dedup_key: String,
    /// What the line is, for a payment platform.
    pub kind: Option<crate::LineKind>,
    /// Sales tax the company collected that is inside the amount, signed like it. `None` when the source does not say.
    pub collected_tax_cents: Option<i64>,
}

const DATE_NAMES: &[&str] = &["date", "posted date", "posting date", "post date", "transaction date"];
const DESCRIPTION_NAMES: &[&str] = &["description", "memo", "payee", "name", "details", "appears on your statement as"];
const AMOUNT_NAMES: &[&str] = &["amount"];
const DEBIT_NAMES: &[&str] = &["debit", "debits", "withdrawal", "withdrawals", "money out"];
const CREDIT_NAMES: &[&str] = &["credit", "credits", "deposit", "deposits", "money in"];
const ID_NAMES: &[&str] = &["reference", "reference number", "reference no.", "transaction id", "id", "ref"];
const DATE_FORMATS: &[&str] = &["%m/%d/%Y", "%Y-%m-%d", "%m/%d/%y", "%m-%d-%Y", "%d %b %Y", "%b %d, %Y"];

pub(crate) fn header_key(name: &str) -> String {
    name.trim().trim_start_matches('\u{feff}').to_lowercase()
}

fn find_column(headers: &[String], explicit: &Option<String>, candidates: &[&str], what: &str) -> CoreResult<Option<usize>> {
    if let Some(name) = explicit {
        let key = header_key(name);
        return match headers.iter().position(|h| *h == key) {
            Some(i) => Ok(Some(i)),
            None => invalid(format!("{what} column {name:?} is not in the file; columns are: {}", headers.join(", "))),
        };
    }
    Ok(candidates.iter().find_map(|c| headers.iter().position(|h| h == c)))
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let t = text.trim();
    DATE_FORMATS.iter().find_map(|f| NaiveDate::parse_from_str(t, f).ok())
}

pub(crate) fn sha(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update((p.len() as u64).to_le_bytes());
        hasher.update(p.as_bytes());
    }
    hex::encode(hasher.finalize())
}

pub fn parse(text: &str, opts: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|e| CoreError::Invalid(format!("cannot read CSV header: {e}")))?
        .iter()
        .map(header_key)
        .collect();

    let date_col = find_column(&headers, &opts.date_column, DATE_NAMES, "date")?
        .ok_or_else(|| CoreError::Invalid(format!("no date column found; columns are: {}", headers.join(", "))))?;
    let desc_col = find_column(&headers, &opts.description_column, DESCRIPTION_NAMES, "description")?
        .ok_or_else(|| CoreError::Invalid(format!("no description column found; columns are: {}", headers.join(", "))))?;
    let amount_col = find_column(&headers, &opts.amount_column, AMOUNT_NAMES, "amount")?;
    let debit_col = find_column(&headers, &opts.debit_column, DEBIT_NAMES, "debit")?;
    let credit_col = find_column(&headers, &opts.credit_column, CREDIT_NAMES, "credit")?;
    let id_col = find_column(&headers, &opts.id_column, ID_NAMES, "id")?;
    if amount_col.is_none() && debit_col.is_none() && credit_col.is_none() {
        return invalid(format!("no amount, debit, or credit column found; columns are: {}", headers.join(", ")));
    }

    let mut rows = Vec::new();
    let mut seen: HashMap<String, u32> = HashMap::new();
    for (index, record) in reader.records().enumerate() {
        let line = index + 2;
        let record = record.map_err(|e| CoreError::Invalid(format!("line {line}: {e}")))?;
        if record.iter().all(|c| c.is_empty()) {
            continue;
        }
        let cell = |i: usize| record.get(i).unwrap_or("").to_string();

        let posted_date = parse_date(&cell(date_col))
            .ok_or_else(|| CoreError::Invalid(format!("line {line}: unrecognized date {:?}", cell(date_col))))?;
        let optional_cents = |col: Option<usize>| -> CoreResult<Option<i64>> {
            match col.map(cell) {
                Some(t) if !t.is_empty() => parse_cents(&t).map(Some).map_err(|e| CoreError::Invalid(format!("line {line}: {e}"))),
                _ => Ok(None),
            }
        };
        let mut amount_cents = match optional_cents(amount_col)? {
            Some(a) => a,
            None => {
                let debit = optional_cents(debit_col)?.unwrap_or(0).abs();
                let credit = optional_cents(credit_col)?.unwrap_or(0).abs();
                credit - debit
            }
        };
        if opts.invert_sign {
            amount_cents = -amount_cents;
        }
        if amount_cents == 0 {
            return invalid(format!("line {line}: amount is zero or missing"));
        }
        let description = cell(desc_col).split_whitespace().collect::<Vec<_>>().join(" ");
        let external_id = id_col.map(cell).filter(|s| !s.is_empty());

        let dedup_key = match &external_id {
            Some(id) => sha(&["id", id]),
            None => {
                // Identical rows on the same day are told apart by their order of appearance.
                let base = sha(&["row", &posted_date.to_string(), &amount_cents.to_string(), &normalize(&description)]);
                let n = seen.entry(base.clone()).or_insert(0);
                *n += 1;
                sha(&["occurrence", &base, &n.to_string()])
            }
        };
        let raw = serde_json::Value::Object(
            headers.iter().enumerate().map(|(i, h)| (h.clone(), serde_json::Value::String(cell(i)))).collect(),
        );
        rows.push(ParsedRow { posted_date, amount_cents, description, external_id, raw, dedup_key, kind: None, collected_tax_cents: None });
    }
    if rows.is_empty() {
        return invalid("the file has no transaction rows");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_amount_column() {
        let csv = "\u{feff}Date,Description,Amount,Reference\n01/05/2026,CLOUDFLARE  INC,-25.00,R1\n01/06/2026,STRIPE TRANSFER,\"1,200.50\",R2\n";
        let rows = parse(csv, &CsvOptions::default()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].posted_date, NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        assert_eq!(rows[0].amount_cents, -2500);
        assert_eq!(rows[0].description, "CLOUDFLARE INC");
        assert_eq!(rows[0].external_id.as_deref(), Some("R1"));
        assert_eq!(rows[1].amount_cents, 120050);
        assert_eq!(rows[0].raw["amount"], "-25.00");
    }

    #[test]
    fn debit_and_credit_columns() {
        let csv = "Posted Date,Payee,Debit,Credit\n2026-01-05,GOOGLE,12.00,\n2026-01-06,APPLE,,300.00\n";
        let rows = parse(csv, &CsvOptions::default()).unwrap();
        assert_eq!(rows[0].amount_cents, -1200);
        assert_eq!(rows[1].amount_cents, 30000);
    }

    #[test]
    fn invert_sign_and_explicit_columns() {
        let csv = "When,What,Charge\n01/05/26,MICROSOFT,10.00\n";
        let opts = CsvOptions {
            invert_sign: true,
            date_column: Some("When".into()),
            description_column: Some("What".into()),
            amount_column: Some("Charge".into()),
            ..Default::default()
        };
        assert_eq!(parse(csv, &opts).unwrap()[0].amount_cents, -1000);
    }

    #[test]
    fn identical_rows_get_distinct_but_repeatable_keys() {
        let csv = "Date,Description,Amount\n01/05/2026,COFFEE,-4.00\n01/05/2026,COFFEE,-4.00\n01/06/2026,COFFEE,-4.00\n";
        let a = parse(csv, &CsvOptions::default()).unwrap();
        let b = parse(csv, &CsvOptions::default()).unwrap();
        assert_ne!(a[0].dedup_key, a[1].dedup_key);
        assert_ne!(a[0].dedup_key, a[2].dedup_key);
        assert_eq!(a.iter().map(|r| &r.dedup_key).collect::<Vec<_>>(), b.iter().map(|r| &r.dedup_key).collect::<Vec<_>>());
    }

    #[test]
    fn external_id_drives_the_key() {
        let one = parse("Date,Description,Amount,Reference\n01/05/2026,A,-4.00,X9\n", &CsvOptions::default()).unwrap();
        let two = parse("Date,Description,Amount,Reference\n01/07/2026,A EDITED,-4.00,X9\n", &CsvOptions::default()).unwrap();
        assert_eq!(one[0].dedup_key, two[0].dedup_key);
    }

    #[test]
    fn helpful_errors() {
        assert!(parse("Foo,Bar\n1,2\n", &CsvOptions::default()).unwrap_err().to_string().contains("no date column"));
        assert!(parse("Date,Description,Amount\nnope,A,1.00\n", &CsvOptions::default()).unwrap_err().to_string().contains("line 2"));
        assert!(parse("Date,Description,Amount\n", &CsvOptions::default()).is_err());
        assert!(parse("Date,Description,Amount\n01/05/2026,A,0.00\n", &CsvOptions::default()).is_err());
    }
}
