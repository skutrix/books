//! Journal entries. Amounts are signed: debits positive, credits negative,
//! so an entry balances exactly when its lines sum to zero.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{invalid, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineDraft {
    pub account_id: i64,
    /// Debit positive, credit negative.
    pub amount_cents: i64,
    #[serde(default)]
    pub memo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryDraft {
    pub entry_date: NaiveDate,
    #[serde(default)]
    pub memo: String,
    pub lines: Vec<LineDraft>,
}

impl EntryDraft {
    pub fn validate(&self) -> CoreResult<()> {
        if self.lines.len() < 2 {
            return invalid("a journal entry needs at least two lines");
        }
        let mut sum: i128 = 0;
        for (i, line) in self.lines.iter().enumerate() {
            if line.amount_cents == 0 {
                return invalid(format!("line {} has a zero amount", i + 1));
            }
            sum += line.amount_cents as i128;
        }
        if sum != 0 {
            return invalid(format!(
                "entry does not balance: debits minus credits = {} cents",
                sum
            ));
        }
        Ok(())
    }

    /// The two-line entry for a bank transaction: `bank_amount_cents` is
    /// positive for money in, which is a debit to the bank's ledger account.
    pub fn for_bank_transaction(
        entry_date: NaiveDate,
        memo: String,
        bank_ledger_account_id: i64,
        counter_account_id: i64,
        bank_amount_cents: i64,
    ) -> Self {
        EntryDraft {
            entry_date,
            memo,
            lines: vec![
                LineDraft { account_id: bank_ledger_account_id, amount_cents: bank_amount_cents, memo: String::new() },
                LineDraft { account_id: counter_account_id, amount_cents: -bank_amount_cents, memo: String::new() },
            ],
        }
    }
}

/// Hash that chains each posted entry to the one before it, so an altered,
/// reordered, or missing entry is detectable.
/// A new account for the chart of accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDraft {
    pub code: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: crate::AccountType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<crate::AccountSubtype>,
}

impl AccountDraft {
    pub fn validate(&self) -> CoreResult<()> {
        if self.subtype.is_some_and(|s| s.kind() != self.kind) {
            return invalid("a bank account is an asset account, and a credit card is a liability account");
        }
        let code = self.code.trim();
        if code.is_empty() || code.len() > 20 || code.chars().any(char::is_whitespace) {
            return invalid("an account code is required: up to 20 characters with no spaces");
        }
        if self.name.trim().is_empty() || self.name.len() > 120 {
            return invalid("an account name is required, up to 120 characters");
        }
        Ok(())
    }
}

/// The most entries one batch may hold.
pub const MAX_BATCH_ENTRIES: usize = 1000;

/// Journal entries that are reviewed and posted together, all or none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDraft {
    /// Where the entries come from, e.g. "QuickBooks Online journal export, all dates".
    pub source: String,
    pub entries: Vec<EntryDraft>,
}

impl BatchDraft {
    pub fn validate(&self) -> CoreResult<()> {
        if self.source.trim().is_empty() {
            return invalid("a batch needs a source: say where the entries come from");
        }
        if self.entries.is_empty() || self.entries.len() > MAX_BATCH_ENTRIES {
            return invalid(format!("a batch holds between 1 and {MAX_BATCH_ENTRIES} entries; split larger imports into several batches"));
        }
        for (i, entry) in self.entries.iter().enumerate() {
            if let Err(err) = entry.validate() {
                return invalid(format!("entry {} of the batch ({}, {:?}): {err}", i + 1, entry.entry_date, entry.memo));
            }
        }
        Ok(())
    }
}

pub fn entry_hash(prev_hash: &str, company_id: i64, seq: i64, draft: &EntryDraft) -> String {
    #[derive(Serialize)]
    struct Canonical<'a> {
        prev: &'a str,
        company_id: i64,
        seq: i64,
        entry_date: String,
        memo: &'a str,
        lines: Vec<(i64, i64, &'a str)>,
    }
    let canonical = Canonical {
        prev: prev_hash,
        company_id,
        seq,
        entry_date: draft.entry_date.format("%Y-%m-%d").to_string(),
        memo: &draft.memo,
        lines: draft.lines.iter().map(|l| (l.account_id, l.amount_cents, l.memo.as_str())).collect(),
    };
    let bytes = serde_json::to_vec(&canonical).expect("canonical entry serializes");
    hex::encode(Sha256::digest(&bytes))
}

pub const GENESIS_HASH: &str = "genesis";

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
    }

    fn draft(amounts: &[i64]) -> EntryDraft {
        EntryDraft {
            entry_date: date(),
            memo: "m".into(),
            lines: amounts.iter().enumerate().map(|(i, a)| LineDraft { account_id: i as i64 + 1, amount_cents: *a, memo: String::new() }).collect(),
        }
    }

    #[test]
    fn rejects_unbalanced_short_and_zero() {
        assert!(draft(&[100, -100]).validate().is_ok());
        assert!(draft(&[100, -60, -40]).validate().is_ok());
        assert!(draft(&[100, -99]).validate().is_err());
        assert!(draft(&[100]).validate().is_err());
        assert!(draft(&[]).validate().is_err());
        assert!(draft(&[100, -100, 0]).validate().is_err());
    }

    #[test]
    fn bank_entry_debits_bank_for_money_in() {
        let d = EntryDraft::for_bank_transaction(date(), "x".into(), 10, 20, -2500);
        assert_eq!(d.lines[0].amount_cents, -2500);
        assert_eq!(d.lines[1].amount_cents, 2500);
        assert!(d.validate().is_ok());
    }

    #[test]
    fn hash_changes_with_any_field() {
        let base = draft(&[100, -100]);
        let h = entry_hash(GENESIS_HASH, 1, 1, &base);
        assert_eq!(h, entry_hash(GENESIS_HASH, 1, 1, &base));
        assert_ne!(h, entry_hash("other", 1, 1, &base));
        assert_ne!(h, entry_hash(GENESIS_HASH, 1, 2, &base));
        let mut changed = base.clone();
        changed.lines[0].amount_cents = 101;
        assert_ne!(h, entry_hash(GENESIS_HASH, 1, 1, &changed));
        let mut memo = base.clone();
        memo.memo = "n".into();
        assert_ne!(h, entry_hash(GENESIS_HASH, 1, 1, &memo));
    }

    proptest! {
        #[test]
        fn validate_accepts_exactly_the_balanced_entries(amounts in proptest::collection::vec(-1_000_000i64..1_000_000, 2..8)) {
            let d = draft(&amounts);
            let balanced = amounts.iter().sum::<i64>() == 0 && amounts.iter().all(|a| *a != 0);
            prop_assert_eq!(d.validate().is_ok(), balanced);
        }
    }
}
