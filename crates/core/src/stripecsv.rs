//! Parses a Stripe balance export into the same rows a bank export gives.
//!
//! Stripe holds money between the customer paying and the payout reaching the
//! bank, so its balance is treated as an account of its own. Each balance
//! transaction becomes one row for the gross amount and, when Stripe kept a
//! fee, a second row for the fee, so the two can be booked to different
//! accounts. Where Stripe is the seller (Managed Payments) it also withholds
//! the sales tax, and counts it in its fee; that part gets a row of its own. A payout is a row that takes money out of the Stripe balance.
//!
//! Two exports are understood: the balance history export from the Dashboard
//! (columns `id`, `Type`, `Amount`, `Fee`, `Net`, `Created (UTC)`) and the
//! itemized balance report (`balance_transaction_id`, `reporting_category`,
//! `gross`, `fee`, `net`, `created_utc`).

use chrono::NaiveDate;

use crate::bankcsv::{header_key, sha, ParsedRow};
use crate::{invalid, money::parse_cents, CoreError, CoreResult, LineKind};

const ID_NAMES: &[&str] = &["id", "balance_transaction_id"];
const TYPE_NAMES: &[&str] = &["type", "reporting_category"];
const GROSS_NAMES: &[&str] = &["amount", "gross"];
const FEE_NAMES: &[&str] = &["fee"];
/// How much of the fee is tax. An optional column; without it the two cannot be told apart.
const WITHHELD_NAMES: &[&str] = &["withheld_tax", "withheld tax"];
/// The sales tax inside the amount that Stripe Tax collected for the company, and its currency. Optional columns, blank
/// for the newest rows until Stripe fills them in.
const COLLECTED_NAMES: &[&str] = &["tax_collected", "tax collected"];
const TAX_CURRENCY_NAMES: &[&str] = &["tax_currency", "tax currency"];
const NET_NAMES: &[&str] = &["net"];
const CREATED_NAMES: &[&str] = &["created (utc)", "created date (utc)", "created_utc", "created"];
const DESCRIPTION_NAMES: &[&str] = &["description"];
const SOURCE_NAMES: &[&str] = &["source", "source_id"];
const CURRENCY_NAMES: &[&str] = &["currency"];

fn column(headers: &[String], names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| headers.iter().position(|h| h == n))
}

fn headers_of(text: &str) -> Vec<String> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    reader.headers().map(|h| h.iter().map(header_key).collect()).unwrap_or_default()
}

/// True when the file has the columns of a Stripe balance export.
pub fn looks_like_stripe(text: &str) -> bool {
    let headers = headers_of(text);
    [ID_NAMES, GROSS_NAMES, FEE_NAMES, NET_NAMES, CREATED_NAMES].iter().all(|names| column(&headers, names).is_some())
}

fn label(kind: &str) -> String {
    let words = kind.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Stripe".into(),
    }
}

/// What a balance transaction of this type is, under either export's name for it.
pub(crate) fn kind_of(kind: &str) -> LineKind {
    match kind.to_lowercase().replace(' ', "_").as_str() {
        "charge" | "payment" => LineKind::Sale,
        "refund" | "payment_refund" | "refund_failure" | "payment_failure_refund" | "partial_capture_reversal" => LineKind::Refund,
        "payout" | "payout_cancel" | "payout_failure" | "payout_reversal" | "transfer" => LineKind::Payout,
        "stripe_fee" | "fee" | "network_cost" | "tax_fee" | "stripe_fx_fee" => LineKind::Fee,
        _ => LineKind::Adjustment,
    }
}

/// What the id of a fee row ends in, after the transaction's id.
const FEE_ID: &str = ":fee";
/// What the id of a withheld tax row ends in, after the transaction's id.
const TAX_ID: &str = ":tax";

/// For the id of a fee row, the id of the tax row that may stand beside it, and the other way round.
pub fn counterpart(external_id: &str) -> Option<String> {
    let swap = |from: &str, to: &str| external_id.strip_suffix(from).map(|id| format!("{id}{to}"));
    swap(FEE_ID, TAX_ID).or_else(|| swap(TAX_ID, FEE_ID))
}

/// Adds the rows for one balance transaction: its gross amount, Stripe's own fee, and the tax it withheld.
/// `fee` is Stripe's figure, which has `withheld` in it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_rows(
    rows: &mut Vec<ParsedRow>,
    id: &str,
    kind: &str,
    description: &str,
    source: &str,
    posted_date: NaiveDate,
    gross: i64,
    fee: i64,
    withheld: i64,
    raw: &serde_json::Value,
) {
    let (what, kind) = (kind_of(kind), label(kind));
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let about = match (description.is_empty(), source.is_empty()) {
        (false, _) => description,
        (true, false) => source.to_string(),
        (true, true) => id.to_string(),
    };
    let mut push = |external_id: String, amount_cents: i64, description: String, kind: LineKind| {
        rows.push(ParsedRow {
            posted_date,
            amount_cents,
            description,
            dedup_key: sha(&["id", &external_id]),
            external_id: Some(external_id),
            raw: raw.clone(),
            kind: Some(kind),
            collected_tax_cents: None,
        });
    };
    if gross != 0 {
        push(id.to_string(), gross, format!("{kind}: {about}"), what);
    }
    if fee != withheld {
        push(format!("{id}{FEE_ID}"), withheld - fee, format!("Stripe fee: {about}"), LineKind::Fee);
    }
    if withheld != 0 {
        push(format!("{id}{TAX_ID}"), -withheld, format!("Tax withheld by Stripe: {about}"), LineKind::WithheldTax);
    }
}

pub fn parse(text: &str) -> CoreResult<Vec<ParsedRow>> {
    let headers = headers_of(text);
    let need = |names: &[&str], what: &str| {
        column(&headers, names).ok_or_else(|| {
            CoreError::Invalid(format!("this is not a Stripe balance export: no {what} column; columns are: {}", headers.join(", ")))
        })
    };
    let id_col = need(ID_NAMES, "id")?;
    let gross_col = need(GROSS_NAMES, "amount")?;
    let fee_col = need(FEE_NAMES, "fee")?;
    let withheld_col = column(&headers, WITHHELD_NAMES);
    let collected_col = column(&headers, COLLECTED_NAMES);
    let tax_currency_col = column(&headers, TAX_CURRENCY_NAMES);
    let net_col = need(NET_NAMES, "net")?;
    let created_col = need(CREATED_NAMES, "created date")?;
    let type_col = column(&headers, TYPE_NAMES);
    let description_col = column(&headers, DESCRIPTION_NAMES);
    let source_col = column(&headers, SOURCE_NAMES);
    let currency_col = column(&headers, CURRENCY_NAMES);

    let mut reader = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let line = index + 2;
        let record = record.map_err(|e| CoreError::Invalid(format!("line {line}: {e}")))?;
        if record.iter().all(|c| c.is_empty()) {
            continue;
        }
        let cell = |i: usize| record.get(i).unwrap_or("").to_string();
        let optional = |col: Option<usize>| col.map(cell).unwrap_or_default();
        let cents = |col: usize| -> CoreResult<i64> {
            let text = cell(col);
            if text.is_empty() {
                return Ok(0);
            }
            parse_cents(&text).map_err(|e| CoreError::Invalid(format!("line {line}: {e}")))
        };

        let id = cell(id_col);
        if id.is_empty() {
            return invalid(format!("line {line}: the transaction has no id"));
        }
        let currency = optional(currency_col);
        if !currency.is_empty() && !currency.eq_ignore_ascii_case("usd") {
            return invalid(format!("line {line}: the amount is in {currency}; only USD balances can be imported"));
        }
        let created = cell(created_col);
        let posted_date = created
            .get(..10)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .ok_or_else(|| CoreError::Invalid(format!("line {line}: unrecognized date {created:?}")))?;
        let (gross, fee, net) = (cents(gross_col)?, cents(fee_col)?, cents(net_col)?);
        let withheld = withheld_col.map(cents).transpose()?.unwrap_or(0);
        if gross - fee != net {
            return invalid(format!("line {line}: amount {gross} less fee {fee} does not equal net {net} (in cents)"));
        }

        let raw = serde_json::Value::Object(
            headers.iter().enumerate().map(|(i, h)| (h.clone(), serde_json::Value::String(cell(i)))).collect(),
        );
        push_rows(&mut rows, &id, &optional(type_col), &optional(description_col), &optional(source_col), posted_date, gross, fee, withheld, &raw);

        // Tax Stripe withheld to pay itself has its own line, and is not the company's to pay again.
        let collected = collected_col.map(cents).transpose()?.unwrap_or(0);
        if collected != 0 && withheld == 0 && matches!(kind_of(&optional(type_col)), LineKind::Sale | LineKind::Refund) {
            let currency = optional(tax_currency_col);
            if !currency.is_empty() && !currency.eq_ignore_ascii_case("usd") {
                return invalid(format!("line {line}: the sales tax is in {currency}, and only US dollars can be split out; leave the tax_collected column out of the export to import the sale with the tax in it"));
            }
            if collected.abs() > gross.abs() {
                return invalid(format!("line {line}: the sales tax is more than the amount it is part of"));
            }
            if let Some(row) = rows.iter_mut().rfind(|r| r.external_id.as_deref() == Some(id.as_str())) {
                row.collected_tax_cents = Some(collected.abs() * gross.signum());
            }
        }
    }
    if rows.is_empty() {
        return invalid("the file has no transaction rows");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bankcsv::{self, CsvOptions};

    const HISTORY: &str = "id,Type,Source,Amount,Fee,Net,Currency,Created (UTC),Available On (UTC),Description\n\
txn_1,charge,ch_1,20.00,0.88,19.12,usd,2026-01-05 18:02,2026-01-07 00:00,Subscription creation\n\
txn_2,payout,po_1,-19.12,0.00,-19.12,usd,2026-01-08 03:10,2026-01-08 00:00,STRIPE PAYOUT\n\
txn_3,stripe_fee,,-0.16,0.00,-0.16,usd,2026-01-09 03:10,2026-01-09 00:00,Billing - Usage Fee\n\
txn_4,refund,re_1,-5.00,0.00,-5.00,usd,2026-01-10 03:10,2026-01-10 00:00,\n";

    #[test]
    fn withheld_tax_is_told_from_the_fee_where_the_file_says_how_much_it_is() {
        let file = "balance_transaction_id,created_utc,currency,gross,fee,withheld_tax,net,reporting_category,source_id,description\n\
txn_1,2026-03-13 10:00:00,usd,10.00,1.50,1.00,8.50,charge,ch_1,\n\
txn_2,2026-03-13 11:00:00,usd,5.00,0.40,,4.60,charge,ch_2,\n\
txn_3,2026-03-13 12:00:00,usd,-10.00,-1.00,-1.00,-9.00,refund,re_1,\n";
        let rows: Vec<_> = parse(file).unwrap().into_iter().map(|r| (r.external_id.unwrap(), r.amount_cents, r.kind.unwrap())).collect();
        let row = |id: &str, cents: i64, kind: LineKind| (id.to_string(), cents, kind);
        assert_eq!(
            rows,
            [
                row("txn_1", 1000, LineKind::Sale),
                row("txn_1:fee", -50, LineKind::Fee),
                row("txn_1:tax", -100, LineKind::WithheldTax),
                row("txn_2", 500, LineKind::Sale),
                row("txn_2:fee", -40, LineKind::Fee),
                row("txn_3", -1000, LineKind::Refund),
                row("txn_3:tax", 100, LineKind::WithheldTax),
            ]
        );
        assert_eq!((counterpart("txn_1:fee").as_deref(), counterpart("txn_1:tax").as_deref(), counterpart("txn_1")), (Some("txn_1:tax"), Some("txn_1:fee"), None));
    }

    #[test]
    fn sales_tax_the_company_collected_is_noted_on_the_line_it_is_part_of() {
        let head = "balance_transaction_id,created_utc,currency,gross,fee,withheld_tax,net,reporting_category,tax_collected,tax_currency\n";
        let read = |line: &str| parse(&format!("{head}{line}\n"));
        let noted = |line: &str| read(line).unwrap().into_iter().map(|r| (r.amount_cents, r.collected_tax_cents)).collect::<Vec<_>>();
        assert_eq!(noted("txn_1,2026-03-13 10:00:00,usd,108.00,3.00,,105.00,charge,8.00,usd"), [(10800, Some(800)), (-300, None)], "the line keeps Stripe's amount");
        // Whichever sign Stripe gives the tax of a refund, it is part of what was given back.
        for tax in ["4.00", "-4.00"] {
            assert_eq!(noted(&format!("txn_2,2026-03-14 10:00:00,usd,-54.00,0.00,,-54.00,refund,{tax},usd")), [(-5400, Some(-400))]);
        }
        assert_eq!(noted("txn_3,2026-03-13 10:00:00,usd,50.00,0.00,,50.00,charge,,"), [(5000, None)], "not known yet");
        assert_eq!(noted("txn_4,2026-03-13 10:00:00,usd,10.80,1.30,0.80,9.50,charge,0.80,usd")[0], (1080, None), "Stripe pays this tax itself");
        assert!(read("txn_5,2026-03-13 10:00:00,usd,108.00,3.00,,105.00,charge,7.00,eur").unwrap_err().to_string().contains("only US dollars"));
        assert!(read("txn_6,2026-03-13 10:00:00,usd,5.00,0.00,,5.00,charge,8.00,usd").unwrap_err().to_string().contains("more than the amount"));
    }

    #[test]
    fn a_charge_becomes_a_gross_row_and_a_fee_row() {
        let rows = parse(HISTORY).unwrap();
        let brief: Vec<(&str, i64, &str)> = rows.iter().map(|r| (r.external_id.as_deref().unwrap(), r.amount_cents, r.description.as_str())).collect();
        assert_eq!(
            brief,
            [
                ("txn_1", 2000, "Charge: Subscription creation"),
                ("txn_1:fee", -88, "Stripe fee: Subscription creation"),
                ("txn_2", -1912, "Payout: STRIPE PAYOUT"),
                ("txn_3", -16, "Stripe fee: Billing - Usage Fee"),
                ("txn_4", -500, "Refund: re_1"),
            ]
        );
        assert_eq!(rows[0].posted_date, NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        assert_eq!(rows.iter().map(|r| r.amount_cents).sum::<i64>(), -516, "the rows add up to the change in the Stripe balance");
        assert_ne!(rows[0].dedup_key, rows[1].dedup_key);
    }

    #[test]
    fn the_itemized_report_reads_the_same() {
        let report = "balance_transaction_id,created_utc,currency,gross,fee,net,reporting_category,source_id,description\n\
txn_1,2026-01-05 18:02:11,usd,20.00,0.88,19.12,charge,ch_1,Subscription creation\n";
        let rows = parse(report).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].dedup_key, parse(HISTORY).unwrap()[0].dedup_key, "the same transaction from either export is one row");
    }

    #[test]
    fn stripe_files_are_recognized_and_bank_files_are_not() {
        assert!(looks_like_stripe(HISTORY));
        assert!(!looks_like_stripe("Date,Description,Amount,Reference\n01/05/2026,A,-4.00,X9\n"));
        assert!(bankcsv::parse(HISTORY, &CsvOptions::default()).is_err(), "a Stripe file is not read as a bank file by accident");
    }

    #[test]
    fn bad_rows_are_explained() {
        let head = "id,Type,Amount,Fee,Net,Currency,Created (UTC)\n";
        assert!(parse(&format!("{head}txn_1,charge,20.00,0.88,19.00,usd,2026-01-05 18:02\n")).unwrap_err().to_string().contains("does not equal net"));
        assert!(parse(&format!("{head}txn_1,charge,20.00,0.88,19.12,eur,2026-01-05 18:02\n")).unwrap_err().to_string().contains("only USD"));
        assert!(parse(&format!("{head}txn_1,charge,20.00,0.88,19.12,usd,yesterday\n")).unwrap_err().to_string().contains("line 2"));
        assert!(parse("Date,Description,Amount\n01/05/2026,A,1.00\n").unwrap_err().to_string().contains("not a Stripe balance export"));
    }
}
