//! One account's records: every posted line on it, with a running balance,
//! narrowed by date, amount and text.

use skutrix_books_core::CoreError;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::{not_found, Account, Store, StoreResult};

/// Which of an account's lines to show. Everything left out is not narrowed by.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RegisterFilter {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    /// Words that must all appear, in any order and any case, in the entry's memo, the line's
    /// memo, the other accounts of the entry, or the bank's description of a linked bank line.
    pub text: Option<String>,
    /// Smallest and largest amount, in cents, regardless of direction.
    pub min_cents: Option<i64>,
    pub max_cents: Option<i64>,
    /// `debit` for lines that debit the account, `credit` for lines that credit it.
    pub side: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct RegisterLine {
    pub entry_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    /// Who was paid or who paid: as someone set it, else as the memo or an attached document names them. Empty when unknown.
    #[sqlx(default)]
    pub payee: String,
    #[serde(skip)]
    pub set_payee: Option<String>,
    #[serde(skip)]
    pub document_payee: Option<String>,
    pub line_memo: String,
    /// Debit positive, credit negative.
    pub amount_cents: i64,
    /// The other accounts of the entry, as "code name; code name".
    pub other_accounts: String,
    /// What the bank or service called the lines this entry is linked to.
    pub bank_text: Option<String>,
    pub reverses_entry_id: Option<i64>,
    pub reversed_by_entry_id: Option<i64>,
    /// How many documents support the entry.
    pub documents: i64,
    /// The account's balance after this line, counting every line and not only the ones shown.
    #[sqlx(default)]
    pub balance_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountRegister {
    pub account: Account,
    /// The account's balance now, from every posted line.
    pub balance_cents: i64,
    /// How many lines the account has in all, and how many the filter kept.
    pub all_lines: i64,
    pub shown_lines: i64,
    /// Sum of the lines the filter kept, and of their debits and credits apart.
    pub shown_total_cents: i64,
    pub shown_debits_cents: i64,
    pub shown_credits_cents: i64,
    /// Newest first. Cut to `limit`; `shown_lines` says how many there are.
    pub lines: Vec<RegisterLine>,
}

/// The bank lines linked to an entry, each as its description and its statement details. A query joins
/// them with the unit and record separators.
pub(crate) fn bank_parts(bank_text: Option<&str>) -> Vec<(String, Option<String>)> {
    bank_text
        .unwrap_or("")
        .split('\u{1e}')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (description, details) = part.split_once('\u{1f}').unwrap_or((part, ""));
            (description.to_string(), (!details.is_empty()).then(|| details.to_string()))
        })
        .collect()
}

/// Who an entry is with, falling back to whom the bank's words name.
pub(crate) fn payee_with_bank(set: Option<&str>, memo: &str, document: Option<&str>, bank: &[(String, Option<String>)]) -> String {
    let payee = crate::entrypage::payee_of(set, memo, document).0;
    if payee.is_empty() {
        return bank.iter().find_map(|(d, s)| skutrix_books_core::bankname::counterparty(d, s.as_deref())).unwrap_or_default();
    }
    payee
}

impl Store {
    pub async fn account_register(&self, company_id: i64, account_id: i64, filter: &RegisterFilter, limit: i64) -> StoreResult<AccountRegister> {
        let account: Option<Account> =
            sqlx::query_as("SELECT * FROM accounts WHERE id = ?1 AND company_id = ?2").bind(account_id).bind(company_id).fetch_optional(&self.pool).await?;
        let Some(account) = account else { return not_found(format!("account {account_id}")) };
        if let Some(side) = filter.side.as_deref() {
            if !["debit", "credit"].contains(&side) {
                return Err(CoreError::Invalid(format!("unknown side {side:?}; use debit or credit")).into());
            }
        }
        let mut lines: Vec<RegisterLine> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT e.id AS entry_id, e.seq, e.entry_date, e.memo, l.memo AS line_memo, l.amount_cents,
                    COALESCE((SELECT group_concat(a.code || ' ' || a.name, '; ') FROM journal_lines o JOIN accounts a ON a.id = o.account_id
                              WHERE o.entry_id = e.id AND o.account_id <> ?2), '') AS other_accounts,
                    (SELECT group_concat(t.description || char(31) || COALESCE((SELECT sd.details FROM bank_line_details sd WHERE sd.bank_transaction_id = t.id), ''), char(30))
                       FROM bank_transactions t
                      WHERE t.id = e.bank_transaction_id OR t.id IN (SELECT m.bank_transaction_id FROM bank_matches m WHERE m.entry_id = e.id)) AS bank_text,
                    e.reverses_entry_id,
                    {set_payee} AS set_payee, {document_payee} AS document_payee,
                    (SELECT r.id FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1) AS reversed_by_entry_id,
                    {evidence} AS documents
             FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id
             WHERE e.company_id = ?1 AND e.posted = 1 AND l.account_id = ?2
             ORDER BY e.entry_date, e.seq, l.line_no",
            evidence = crate::documents::ENTRY_EVIDENCE.replace("{e}", "e.id"),
            set_payee = crate::entrypage::SET_PAYEE,
            document_payee = crate::entrypage::DOCUMENT_PAYEE,
        )))
        .bind(company_id)
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;

        let mut balance = 0;
        for line in &mut lines {
            // Each linked bank line arrives as its description and its statement details; show the name those give.
            let bank = bank_parts(line.bank_text.as_deref());
            line.bank_text = (!bank.is_empty()).then(|| bank.iter().map(|(d, s)| skutrix_books_core::bankname::display_name(d, s.as_deref())).collect::<Vec<_>>().join(" | "));
            line.payee = payee_with_bank(line.set_payee.as_deref(), &line.memo, line.document_payee.as_deref(), &bank);
            balance += line.amount_cents;
            line.balance_cents = balance;
        }
        let all_lines = lines.len() as i64;

        let words: Vec<String> = filter.text.as_deref().unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
        let (from, to) = (filter.from.map(|d| d.format("%Y-%m-%d").to_string()), filter.to.map(|d| d.format("%Y-%m-%d").to_string()));
        lines.retain(|line| {
            let size = line.amount_cents.abs();
            let haystack = format!("{} {} {} {} {}", line.payee, line.memo, line.line_memo, line.other_accounts, line.bank_text.as_deref().unwrap_or("")).to_lowercase();
            from.as_deref().is_none_or(|d| line.entry_date.as_str() >= d)
                && to.as_deref().is_none_or(|d| line.entry_date.as_str() <= d)
                && filter.min_cents.is_none_or(|min| size >= min)
                && filter.max_cents.is_none_or(|max| size <= max)
                && match filter.side.as_deref() {
                    Some("debit") => line.amount_cents > 0,
                    Some("credit") => line.amount_cents < 0,
                    _ => true,
                }
                && words.iter().all(|word| haystack.contains(word))
        });
        let shown_debits_cents: i64 = lines.iter().map(|l| l.amount_cents.max(0)).sum();
        let shown_credits_cents: i64 = lines.iter().map(|l| l.amount_cents.min(0)).sum();
        let shown_lines = lines.len() as i64;
        lines.reverse();
        lines.truncate(limit.max(1) as usize);
        Ok(AccountRegister {
            account,
            balance_cents: balance,
            all_lines,
            shown_lines,
            shown_total_cents: shown_debits_cents + shown_credits_cents,
            shown_debits_cents,
            shown_credits_cents,
            lines,
        })
    }
}
