//! Journal entries. Amounts are signed: debits positive, credits negative,
//! so an entry balances exactly when its lines sum to zero.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::money::format_cents;
use crate::{invalid, AccountType, CoreResult};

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

/// What part of a payment was for. The amount is a share of the payment, whichever way the money went,
/// so it is negative only for what was taken off, such as a fee kept back from a deposit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitPart {
    pub account_id: i64,
    pub amount_cents: i64,
    #[serde(default)]
    pub memo: String,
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

    /// The entry for a bank transaction that was for several things. The parts must add up to the payment.
    pub fn for_split_transaction(entry_date: NaiveDate, memo: String, bank_ledger_account_id: i64, bank_amount_cents: i64, parts: &[SplitPart]) -> CoreResult<Self> {
        if parts.len() < 2 {
            return invalid("a split needs at least two parts; to book the whole payment to one account, categorize it");
        }
        if parts.iter().any(|p| p.account_id == bank_ledger_account_id) {
            return invalid("a part cannot be booked to the bank's own ledger account");
        }
        if parts.iter().any(|p| p.amount_cents == 0) {
            return invalid("each part needs an amount");
        }
        let payment = (bank_amount_cents as i128).abs();
        let total: i128 = parts.iter().map(|p| p.amount_cents as i128).sum();
        if total != payment {
            // Beyond what cents can hold only when the amounts are nonsense, and then the figure does not matter.
            let shown = |cents: i128| format_cents(cents.clamp(-(i64::MAX as i128), i64::MAX as i128) as i64);
            return invalid(format!("the parts add up to {} but the payment is {}, a difference of {}", shown(total), shown(payment), shown(payment - total)));
        }
        let away = -bank_amount_cents.signum();
        let mut lines = vec![LineDraft { account_id: bank_ledger_account_id, amount_cents: bank_amount_cents, memo: String::new() }];
        lines.extend(parts.iter().map(|p| LineDraft { account_id: p.account_id, amount_cents: away * p.amount_cents, memo: p.memo.clone() }));
        Ok(EntryDraft { entry_date, memo, lines })
    }
}

/// What one account stood at when the books begin, the way its kind is usually shown: what is owned, owed,
/// put in, earned or spent is positive. An amount that goes the other way, such as a loss carried forward, is negative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningBalance {
    pub account_id: i64,
    pub amount_cents: i64,
}

impl OpeningBalance {
    /// Turns an amount as it is shown into a debit or credit, and one of those back.
    fn turned(amount_cents: i64, kind: AccountType) -> i64 {
        if matches!(kind, AccountType::Asset | AccountType::Expense) { amount_cents } else { -amount_cents }
    }

    pub fn from_ledger(account_id: i64, ledger_cents: i64, kind: AccountType) -> Self {
        OpeningBalance { account_id, amount_cents: Self::turned(ledger_cents, kind) }
    }
}

impl EntryDraft {
    /// The entry that starts the books. What the balances do not explain is never booked unasked: it is
    /// refused, unless the owner named the equity account that it belongs to.
    pub fn for_opening_balances(entry_date: NaiveDate, balances: &[(OpeningBalance, AccountType)], rest: Option<(i64, AccountType)>) -> CoreResult<Self> {
        let mut seen = std::collections::HashSet::new();
        if !balances.iter().map(|(b, _)| b.account_id).chain(rest.map(|(id, _)| id)).all(|id| seen.insert(id)) {
            return invalid("each account can have one opening balance, and the account for the rest cannot have one of its own");
        }
        if rest.is_some_and(|(_, kind)| kind != AccountType::Equity) {
            return invalid("the rest can only go to an equity account");
        }
        let mut lines: Vec<LineDraft> = Vec::new();
        for (balance, kind) in balances.iter().filter(|(b, _)| b.amount_cents != 0) {
            lines.push(LineDraft { account_id: balance.account_id, amount_cents: OpeningBalance::turned(balance.amount_cents, *kind), memo: String::new() });
        }
        if lines.is_empty() {
            return invalid("enter at least one balance");
        }
        let difference: i128 = lines.iter().map(|l| l.amount_cents as i128).sum();
        if difference != 0 {
            let cents = i64::try_from(difference).map_err(|_| crate::CoreError::Invalid("the balances are too large".into()))?;
            let Some((account_id, _)) = rest else {
                return invalid(format!("the balances do not agree: {} is not accounted for. Check them, or choose the equity account it belongs to", format_cents(cents)));
            };
            lines.push(LineDraft { account_id, amount_cents: -cents, memo: String::new() });
        }
        Ok(EntryDraft { entry_date, memo: "Opening balances".into(), lines })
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
    fn a_split_books_each_part_against_the_payment() {
        let part = |account_id, amount_cents| SplitPart { account_id, amount_cents, memo: "p".into() };
        let split = |bank, parts: &[SplitPart]| EntryDraft::for_split_transaction(date(), "x".into(), 10, bank, parts);
        let amounts = |d: EntryDraft| d.lines.iter().map(|l| (l.account_id, l.amount_cents)).collect::<Vec<_>>();

        let paid = split(-2500, &[part(20, 2000), part(30, 500)]).unwrap();
        assert!(paid.validate().is_ok());
        assert_eq!(amounts(paid), [(10, -2500), (20, 2000), (30, 500)]);
        // A deposit from which a fee was kept back.
        let received = split(9700, &[part(40, 10000), part(50, -300)]).unwrap();
        assert!(received.validate().is_ok());
        assert_eq!(amounts(received), [(10, 9700), (40, -10000), (50, 300)]);

        for (parts, says) in [
            (vec![part(20, 2000), part(30, 400)], "a difference of 1.00"),
            (vec![part(20, 2000), part(30, 600)], "a difference of -1.00"),
            (vec![part(20, -2000), part(30, -500)], "a difference of"),
            (vec![part(20, 2500)], "at least two parts"),
            (vec![part(20, 2500), part(30, 0)], "needs an amount"),
            (vec![part(20, 2000), part(10, 500)], "own ledger account"),
            (vec![part(20, i64::MAX), part(30, i64::MAX)], "add up to"),
        ] {
            let err = split(-2500, &parts).unwrap_err().to_string();
            assert!(err.contains(says), "{says}: {err}");
        }
    }

    #[test]
    fn opening_balances_book_a_difference_only_where_the_owner_said() {
        use AccountType::*;
        let of = |balances: &[(i64, i64, AccountType)], rest| {
            let balances: Vec<_> = balances.iter().map(|(account_id, amount_cents, kind)| (OpeningBalance { account_id: *account_id, amount_cents: *amount_cents }, *kind)).collect();
            EntryDraft::for_opening_balances(date(), &balances, rest)
        };
        let amounts = |d: EntryDraft| d.lines.iter().map(|l| (l.account_id, l.amount_cents)).collect::<Vec<_>>();

        // Bank, card, stock, loss so far, and income and expenses since the year began.
        let full = of(&[(1, 9000, Asset), (2, 2000, Liability), (3, 8000, Equity), (4, -1500, Equity), (5, 700, Income), (6, 200, Expense), (7, 0, Asset)], None).unwrap();
        assert!(full.validate().is_ok());
        assert_eq!(amounts(full), [(1, 9000), (2, -2000), (3, -8000), (4, 1500), (5, -700), (6, 200)]);
        let rest = of(&[(1, 9000, Asset), (2, 2000, Liability)], Some((3, Equity))).unwrap();
        assert!(rest.validate().is_ok());
        assert_eq!(amounts(rest), [(1, 9000), (2, -2000), (3, -7000)]);
        for (kind, shown) in [(Asset, -2000), (Expense, -2000), (Liability, 2000), (Equity, 2000), (Income, 2000)] {
            assert_eq!(OpeningBalance::from_ledger(2, -2000, kind).amount_cents, shown, "{kind}");
        }

        for (balances, rest, says) in [
            (vec![(1, 9000, Asset), (2, 2000, Liability)], None, "70.00 is not accounted for"),
            (vec![(1, 9000, Asset)], Some((2, Liability)), "only go to an equity account"),
            (vec![(1, 9000, Asset), (3, 100, Equity)], Some((3, Equity)), "one of its own"),
            (vec![(1, 9000, Asset), (1, 100, Asset)], Some((3, Equity)), "one opening balance"),
            (vec![(1, 0, Asset)], Some((3, Equity)), "at least one balance"),
            (vec![], None, "at least one balance"),
        ] {
            let err = of(&balances, rest).unwrap_err().to_string();
            assert!(err.contains(says), "{says}: {err}");
        }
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
