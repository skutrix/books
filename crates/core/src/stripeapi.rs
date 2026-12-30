//! Turns balance transactions from Stripe's API into the same rows the CSV
//! export gives, so a file import and an API sync of the same period never
//! produce a line twice.

use std::collections::HashMap;

use chrono::DateTime;
use serde::{Deserialize, Serialize};

use crate::bankcsv::ParsedRow;
use crate::stripecsv::push_rows;
use crate::{invalid, CoreResult};

/// One part of a transaction's fee.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeeDetail {
    pub amount: i64,
    /// `stripe_fee`, `withheld_tax` and others. `tax` is tax on Stripe's own fee, so it belongs to the fee.
    #[serde(default, rename = "type")]
    pub kind: String,
}

/// A balance transaction as `GET /v1/balance_transactions` returns it.
/// Amounts are in cents; `fee` is positive and `net` is `amount - fee`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalanceTransaction {
    pub id: String,
    pub amount: i64,
    #[serde(default)]
    pub fee: i64,
    #[serde(default)]
    pub fee_details: Vec<FeeDetail>,
    pub net: i64,
    pub currency: String,
    /// Seconds since 1970, UTC.
    pub created: i64,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: String,
    /// The id of the charge, payout or other object behind the transaction.
    #[serde(default)]
    pub source: Option<serde_json::Value>,
}

impl BalanceTransaction {
    /// The id of what is behind the transaction; empty when there is nothing.
    pub fn source_id(&self) -> &str {
        match &self.source {
            Some(serde_json::Value::String(id)) => id,
            Some(object) => object.get("id").and_then(|v| v.as_str()).unwrap_or_default(),
            None => "",
        }
    }

    /// Sales tax Stripe took out to pay it itself. It is part of `fee`.
    pub fn withheld(&self) -> i64 {
        self.fee_details.iter().filter(|d| d.kind == "withheld_tax").map(|d| d.amount).sum()
    }
}

/// `taxes` is the sales tax the company collected in each transaction, by its id, signed like its amount.
pub fn rows(transactions: &[BalanceTransaction], taxes: &HashMap<String, i64>) -> CoreResult<Vec<ParsedRow>> {
    let mut rows = Vec::new();
    for t in transactions {
        if !t.currency.eq_ignore_ascii_case("usd") {
            return invalid(format!("Stripe transaction {} is in {}; only USD balances can be imported", t.id, t.currency));
        }
        if t.amount - t.fee != t.net {
            return invalid(format!("Stripe transaction {}: amount {} less fee {} does not equal net {} (in cents)", t.id, t.amount, t.fee, t.net));
        }
        let Some(created) = DateTime::from_timestamp(t.created, 0) else {
            return invalid(format!("Stripe transaction {} has an impossible date", t.id));
        };
        let raw = serde_json::to_value(t).expect("transaction serializes");
        push_rows(&mut rows, &t.id, &t.kind, t.description.as_deref().unwrap_or(""), t.source_id(), created.date_naive(), t.amount, t.fee, t.withheld(), &raw);
    }
    for row in &mut rows {
        row.collected_tax_cents = row.external_id.as_ref().and_then(|id| taxes.get(id)).copied();
    }
    Ok(rows)
}

/// What a Stripe secret key allows, judged from its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// Starts with `rk_`: limited to the permissions chosen for it.
    Restricted,
    /// Starts with `sk_`: can do anything in the account.
    FullAccess,
}

impl KeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyKind::Restricted => "restricted",
            KeyKind::FullAccess => "full_access",
        }
    }
}

/// Checks that `key` looks like a Stripe secret key. The message never repeats the key.
pub fn key_kind(key: &str) -> CoreResult<KeyKind> {
    let well_formed = key.len() >= 20 && key.len() <= 300 && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    match key {
        _ if !well_formed => invalid("that does not look like a Stripe key: it should be one long word starting with rk_live_"),
        k if k.starts_with("rk_") => Ok(KeyKind::Restricted),
        k if k.starts_with("sk_") => Ok(KeyKind::FullAccess),
        k if k.starts_with("pk_") => invalid("that is a publishable key, which cannot read your balance; create a restricted key (it starts with rk_)"),
        _ => invalid("that does not look like a Stripe key: it should start with rk_live_"),
    }
}

/// The last four characters, to tell keys apart without showing them.
pub fn key_hint(key: &str) -> String {
    let tail: String = key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stripecsv;

    fn sample() -> Vec<BalanceTransaction> {
        serde_json::from_value(serde_json::json!([
            { "id": "txn_1", "object": "balance_transaction", "amount": 2000, "fee": 88, "net": 1912, "currency": "usd", "created": 1767636120,
              "description": "Subscription creation", "type": "charge", "source": "ch_1", "status": "available", "fee_details": [] },
            { "id": "txn_2", "amount": -1912, "fee": 0, "net": -1912, "currency": "usd", "created": 1767841800,
              "description": "STRIPE PAYOUT", "type": "payout", "source": { "id": "po_1", "object": "payout" } },
            { "id": "txn_4", "amount": -500, "fee": 0, "net": -500, "currency": "usd", "created": 1768014600, "description": null, "type": "refund", "source": "re_1" }
        ]))
        .unwrap()
    }

    #[test]
    fn api_rows_are_the_same_lines_the_csv_export_gives() {
        let from_api = rows(&sample(), &HashMap::new()).unwrap();
        let csv = "id,Type,Source,Amount,Fee,Net,Currency,Created (UTC),Description\n\
txn_1,charge,ch_1,20.00,0.88,19.12,usd,2026-01-05 18:02,Subscription creation\n\
txn_2,payout,po_1,-19.12,0.00,-19.12,usd,2026-01-08 03:10,STRIPE PAYOUT\n\
txn_4,refund,re_1,-5.00,0.00,-5.00,usd,2026-01-10 03:10,\n";
        let from_csv = stripecsv::parse(csv).unwrap();
        let brief = |rows: &[ParsedRow]| rows.iter().map(|r| (r.dedup_key.clone(), r.posted_date, r.amount_cents, r.description.clone())).collect::<Vec<_>>();
        assert_eq!(brief(&from_api), brief(&from_csv));
        assert_eq!(from_api.len(), 4);
    }

    #[test]
    fn tax_stripe_withheld_is_not_its_fee() {
        let sale: Vec<BalanceTransaction> = serde_json::from_value(serde_json::json!([{
            "id": "txn_1", "amount": 1000, "fee": 150, "net": 850, "currency": "usd", "created": 1773396000, "description": null, "type": "charge", "source": "ch_1",
            "fee_details": [
                { "amount": 45, "currency": "usd", "type": "stripe_fee", "description": "Stripe processing fees", "application": null },
                { "amount": 5, "currency": "usd", "type": "tax", "description": "VAT", "application": null },
                { "amount": 100, "currency": "usd", "type": "withheld_tax", "description": null, "application": null }
            ]
        }]))
        .unwrap();
        let lines: Vec<_> = rows(&sale, &HashMap::new()).unwrap().into_iter().map(|r| (r.description, r.amount_cents)).collect();
        assert_eq!(lines, [("Charge: ch_1".to_string(), 1000), ("Stripe fee: ch_1".to_string(), -50), ("Tax withheld by Stripe: ch_1".to_string(), -100)]);
    }

    #[test]
    fn other_currencies_and_bad_sums_are_refused() {
        let mut euro = sample();
        euro[0].currency = "eur".into();
        assert!(rows(&euro, &HashMap::new()).unwrap_err().to_string().contains("only USD"));
        let mut wrong = sample();
        wrong[0].net = 1900;
        assert!(rows(&wrong, &HashMap::new()).unwrap_err().to_string().contains("does not equal net"));
    }

    #[test]
    fn keys_are_told_apart_by_prefix_and_never_echoed() {
        assert_eq!(key_kind("rk_live_an_invented_key_QrSt").unwrap(), KeyKind::Restricted);
        assert_eq!(key_kind("sk_test_an_invented_key_QrSt").unwrap(), KeyKind::FullAccess);
        for bad in ["pk_live_an_invented_key_QrSt", "rk_live_short", "hello there this is not a key", "rk_live_an invented_key_QrSt"] {
            let message = key_kind(bad).unwrap_err().to_string();
            assert!(!message.contains(bad), "{message}");
        }
        assert_eq!(key_hint("rk_live_an_invented_key_QrSt"), "…QrSt");
    }
}
