//! Parses Google Play's monthly earnings report.
//!
//! The report has a line per order for the charge, for Google's fee, and for any tax or refund, each with
//! the amount in the currency Google pays in. Google gives no line an id of its own, so one is made from
//! what the line says; lines that say the same are told apart by their order in the file.

use std::collections::HashMap;

use chrono::NaiveDate;

use crate::bankcsv::{header_key, sha, ParsedRow};
use crate::money::{cents_of, parse_millionths};
use crate::{invalid, CoreError, CoreResult, LineKind};

const ORDER: &[&str] = &["description", "order number"];
const DATE: &[&str] = &["transaction date"];
const TIME: &[&str] = &["transaction time"];
const KIND: &[&str] = &["transaction type"];
const TAX: &[&str] = &["tax type"];
const TITLE: &[&str] = &["product title"];
const SKU: &[&str] = &["sku id"];
const CURRENCY: &[&str] = &["merchant currency"];
const AMOUNT: &[&str] = &["amount (merchant currency)"];

fn headers_of(text: &str) -> Vec<String> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    reader.headers().map(|h| h.iter().map(header_key).collect()).unwrap_or_default()
}

fn column(headers: &[String], names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| headers.iter().position(|h| h == n))
}

pub fn looks_like_play(text: &str) -> bool {
    let headers = headers_of(text);
    [KIND, CURRENCY, AMOUNT].iter().all(|names| column(&headers, names).is_some())
}

fn kind_of(words: &str) -> LineKind {
    match words.to_lowercase().as_str() {
        "charge" | "charge rebill" => LineKind::Sale,
        "charge refund" => LineKind::Refund,
        "google fee" | "google fee refund" | "google fee rebill" => LineKind::Fee,
        "tax" | "tax refund" | "tax rebill" => LineKind::Tax,
        _ => LineKind::Adjustment,
    }
}

fn date_of(text: &str) -> Option<NaiveDate> {
    ["%b %d, %Y", "%B %d, %Y", "%Y-%m-%d", "%m/%d/%Y"].iter().find_map(|f| NaiveDate::parse_from_str(text, f).ok())
}

pub fn parse(text: &str) -> CoreResult<Vec<ParsedRow>> {
    let headers = headers_of(text);
    let need = |names: &[&str]| {
        column(&headers, names).ok_or_else(|| CoreError::Invalid(format!("this is not a Google Play earnings report: no \"{}\" column; columns are: {}", names[0], headers.join(", "))))
    };
    let (order_col, date_col, kind_col, currency_col, amount_col) = (need(ORDER)?, need(DATE)?, need(KIND)?, need(CURRENCY)?, need(AMOUNT)?);
    let maybe = |names: &[&str]| column(&headers, names);
    let (time_col, tax_col, title_col, sku_col) = (maybe(TIME), maybe(TAX), maybe(TITLE), maybe(SKU));

    let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let line = index + 2;
        let record = record.map_err(|e| CoreError::Invalid(format!("line {line}: {e}")))?;
        let cell = |i: Option<usize>| i.and_then(|i| record.get(i)).unwrap_or("");
        if record.iter().all(str::is_empty) {
            continue;
        }
        let (order, words, currency) = (cell(Some(order_col)), cell(Some(kind_col)), cell(Some(currency_col)));
        if !currency.eq_ignore_ascii_case("usd") {
            return invalid(format!("line {line}: Google pays you in {currency}; only USD can be imported"));
        }
        let posted_date = date_of(cell(Some(date_col))).ok_or_else(|| CoreError::Invalid(format!("line {line}: not a date: {:?}", cell(Some(date_col)))))?;
        let amount_cents = cents_of(parse_millionths(cell(Some(amount_col))).map_err(|e| CoreError::Invalid(format!("line {line}: {e}")))?);
        let kind = kind_of(words);
        // The two kinds whose direction is certain. Were a report to count another way round, booking it would be wrong throughout.
        let upside_down = match words.to_lowercase().as_str() {
            "charge" => amount_cents < 0,
            "google fee" => amount_cents > 0,
            _ => false,
        };
        if upside_down {
            return invalid(format!("line {line}: a \"{words}\" of {} has the opposite sign of what Google Play reports use, so nothing was imported", cell(Some(amount_col))));
        }
        let parts = [order, words, cell(tax_col), cell(Some(date_col)), cell(time_col), cell(sku_col), cell(Some(amount_col))];
        let same = seen.entry(parts.join("\u{1f}")).or_default();
        *same += 1;
        if amount_cents == 0 {
            continue;
        }
        let title = [cell(title_col), cell(sku_col)].into_iter().find(|t| !t.is_empty()).unwrap_or("");
        let about: Vec<&str> = [title, order].into_iter().filter(|t| !t.is_empty()).collect();
        let named = match kind {
            LineKind::Sale => "Google Play sale".to_string(),
            LineKind::Refund => "Google Play refund".to_string(),
            LineKind::Fee => format!("Google Play {}", words.to_lowercase().trim_start_matches("google ")),
            _ => format!("Google Play {}", words.to_lowercase()),
        };
        let occurrence = same.to_string();
        let mut key = vec!["play"];
        key.extend(parts);
        key.push(&occurrence);
        rows.push(ParsedRow {
            posted_date,
            amount_cents,
            description: if about.is_empty() { named } else { format!("{named}: {}", about.join(", ")) },
            external_id: (!order.is_empty()).then(|| order.to_string()),
            raw: serde_json::Value::Object(headers.iter().zip(record.iter()).map(|(h, v)| (h.clone(), v.into())).collect()),
            dedup_key: sha(&key),
            kind: Some(kind),
            collected_tax_cents: None,
        });
    }
    Ok(rows)
}

#[cfg(test)]
pub(crate) const SAMPLE: &str = "Description,Transaction Date,Transaction Time,Tax Type,Transaction Type,Refund Type,Product Title,Product id,Product Type,Sku Id,Hardware,Buyer Country,Buyer State,Buyer Postal Code,Buyer Currency,Amount (Buyer Currency),Currency Conversion Rate,Merchant Currency,Amount (Merchant Currency)\n\
GPA.1111-1111-1111-11111,\"Nov 17, 2026\",9:14:02 AM PST,,Charge,,Pro plan,com.example,1,pro,phone,DE,,10115,EUR,10.00,1.095700,USD,10.96\n\
GPA.1111-1111-1111-11111,\"Nov 17, 2026\",9:14:02 AM PST,,Google fee,,Pro plan,com.example,1,pro,phone,DE,,10115,EUR,-1.50,1.095700,USD,-1.64\n\
GPA.2222-2222-2222-22222,\"Nov 19, 2026\",1:00:00 PM PST,,Charge refund,Full,Pro plan,com.example,1,pro,phone,US,CA,94105,USD,-4.99,1,USD,-4.99\n\
GPA.2222-2222-2222-22222,\"Nov 19, 2026\",1:00:00 PM PST,,Google fee refund,Full,Pro plan,com.example,1,pro,phone,US,CA,94105,USD,0.75,1,USD,0.75\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_keeps_its_kind_and_the_amount_google_pays() {
        assert!(looks_like_play(SAMPLE));
        let rows = parse(SAMPLE).unwrap();
        let said: Vec<_> = rows.iter().map(|r| (r.kind.unwrap(), r.amount_cents, r.posted_date.to_string())).collect();
        assert_eq!(
            said,
            [
                (LineKind::Sale, 1096, "2026-11-17".into()),
                (LineKind::Fee, -164, "2026-11-17".into()),
                (LineKind::Refund, -499, "2026-11-19".into()),
                (LineKind::Fee, 75, "2026-11-19".into())
            ]
        );
        assert_eq!(rows[1].description, "Google Play fee: Pro plan, GPA.1111-1111-1111-11111");
        let keys: std::collections::HashSet<_> = rows.iter().map(|r| &r.dedup_key).collect();
        assert_eq!(keys.len(), 4);
        assert_eq!(parse(SAMPLE).unwrap(), rows, "reading it again gives the same lines");
    }

    #[test]
    fn equal_lines_are_kept_apart_and_unsure_ones_are_not_booked() {
        let charge = SAMPLE.lines().nth(1).unwrap();
        let twice = format!("{}\n{charge}\n{charge}\n{}\n", SAMPLE.lines().next().unwrap(), charge.replace(",Charge,", ",Something new,"));
        let rows = parse(&twice).unwrap();
        assert_ne!(rows[0].dedup_key, rows[1].dedup_key);
        assert_eq!(rows[2].kind, Some(LineKind::Adjustment));
    }

    #[test]
    fn a_report_in_another_currency_or_with_signs_reversed_is_refused() {
        assert!(parse(&SAMPLE.replace(",USD,10.96", ",EUR,10.96")).unwrap_err().to_string().contains("only USD"));
        assert!(parse(&SAMPLE.replace("USD,-1.64", "USD,1.64")).unwrap_err().to_string().contains("opposite sign"));
        assert!(parse("Date,Amount\n2026-01-01,5\n").unwrap_err().to_string().contains("not a Google Play earnings report"));
    }
}
