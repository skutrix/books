//! Where the books stand against what the banks report: the ledger's figures,
//! what they would be with the lines that are not posted yet, and everything
//! that keeps the two apart.

use serde::Serialize;

use crate::{Store, StoreResult};

/// Something that stands between the books and the banks, in plain words.
#[derive(Debug, Clone, Serialize)]
pub struct PositionProblem {
    /// `unposted`, `statement`, `connection`, `platform` or `excluded`.
    pub kind: String,
    pub text: String,
    /// The page of the app where it is dealt with.
    pub page: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Position {
    /// Cash in bank and card accounts per the ledger, from posted entries. What a payment platform owes is not cash yet.
    pub cash_cents: i64,
    /// Income less expenses per the ledger, all dates.
    pub net_income_cents: i64,
    /// Bank lines not in the books yet: awaiting a category, or with a proposal awaiting a decision.
    pub unposted_lines: i64,
    pub unposted_uncategorized: i64,
    pub unposted_pending: i64,
    pub unposted_cents: i64,
    /// The ledger's cash with those lines added: what the banks themselves should show.
    pub cash_with_unposted_cents: i64,
    /// Net income once they are booked. A line with no category yet is counted as income or expense, which it usually is.
    pub net_income_with_unposted_cents: i64,
    pub problems: Vec<PositionProblem>,
}

/// A connection's account name, the balance it reported, the balance the books expected, and its last error.
type ConnectionState = (String, Option<i64>, Option<i64>, Option<String>, String);

/// "$1,234.50", as the owner reads it.
pub fn dollars(cents: i64) -> String {
    let whole = (cents.abs() / 100).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}${grouped}.{:02}", if cents < 0 { "-" } else { "" }, cents.abs() % 100)
}

fn count(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Store {
    pub async fn position(&self, company_id: i64) -> StoreResult<Position> {
        self.company(company_id).await?;
        let cash_cents: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(l.amount_cents), 0) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id
             WHERE e.company_id = ?1 AND e.posted = 1 AND l.account_id IN (SELECT ledger_account_id FROM bank_accounts WHERE company_id = ?1 AND feed = 'bank')",
        )
        .bind(company_id)
        .fetch_one(&self.pool)
        .await?;
        // Income and expense lines are credits and debits; net income is the credit side of their sum.
        let net_income_cents: i64 = sqlx::query_scalar(
            "SELECT COALESCE(-SUM(l.amount_cents), 0) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id JOIN accounts a ON a.id = l.account_id
             WHERE e.company_id = ?1 AND e.posted = 1 AND a.type IN ('income', 'expense')",
        )
        .bind(company_id)
        .fetch_one(&self.pool)
        .await?;

        let platforms: Vec<i64> = sqlx::query_scalar("SELECT id FROM bank_accounts WHERE company_id = ?1 AND feed <> 'bank'").bind(company_id).fetch_all(&self.pool).await?;
        let mut lines = self.bank_transactions(company_id, None, -1).await?;
        lines.retain(|t| !platforms.contains(&t.bank_account_id));
        let waiting = |status: &'static str| lines.iter().filter(move |t| t.status == status);
        let (uncategorized, pending) = (waiting("uncategorized").count() as i64, waiting("pending").count() as i64);
        let unposted_cents: i64 = lines.iter().filter(|t| t.status == "uncategorized" || t.status == "pending").map(|t| t.amount_cents).sum();
        // What the proposals in review would add to income and expense, whether or not a bank line is behind them.
        let pending_effect: i64 = sqlx::query_scalar(
            "SELECT COALESCE(-SUM(json_extract(j.value, '$.amount_cents')), 0)
             FROM proposals p, json_each(p.payload, '$.lines') j JOIN accounts a ON a.id = json_extract(j.value, '$.account_id')
             WHERE p.company_id = ?1 AND p.kind = 'journal_entry' AND p.status IN ('proposed', 'escalated') AND a.type IN ('income', 'expense')",
        )
        .bind(company_id)
        .fetch_one(&self.pool)
        .await?;
        // A platform's payout only moves money, and shows up in the bank's own lines.
        let undecided: Vec<(i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT t.amount_cents, COALESCE(t.kind, '') = 'payout' FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
             WHERE t.company_id = ?1 AND b.feed <> 'bank' AND {}",
            crate::platforms::OPEN
        )))
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let uncategorized_effect: i64 = waiting("uncategorized").map(|t| t.amount_cents).sum::<i64>() + undecided.iter().filter(|(_, payout)| !payout).map(|(cents, _)| cents).sum::<i64>();

        let mut problems = Vec::new();
        if uncategorized + pending > 0 {
            let mut parts = Vec::new();
            if uncategorized > 0 {
                parts.push(format!("{} a category", count(uncategorized, "needs", "need")));
            }
            if pending > 0 {
                parts.push(format!("{} in review", count(pending, "is", "are")));
            }
            problems.push(PositionProblem {
                kind: "unposted".into(),
                text: format!(
                    "{} from the banks, {} in all, {} not in the books yet: {}.",
                    count(uncategorized + pending, "line", "lines"),
                    dollars(unposted_cents),
                    if uncategorized + pending == 1 { "is" } else { "are" },
                    parts.join(", ")
                ),
                page: if uncategorized > 0 { "bank" } else { "review" }.into(),
            });
        }
        let opening = self.opening_state(company_id).await?;
        if let (Some(date), Some(first)) = (opening.entry_date, opening.first_activity) {
            if first <= date {
                problems.push(PositionProblem {
                    kind: "opening".into(),
                    text: format!("The opening balances of {date} may count twice: the books now have entries or bank lines from {first} on. Move the balances back or remove them."),
                    page: "accounts/opening".into(),
                });
            }
        }
        let to_decide: i64 = self.platform_lines_to_decide(company_id, None).await?;
        if to_decide > 0 {
            problems.push(PositionProblem {
                kind: "platform".into(),
                text: format!("{} from a payment platform {} your decision.", count(to_decide, "line", "lines"), if to_decide == 1 { "needs" } else { "need" }),
                page: "platforms".into(),
            });
        }
        for check in self.statement_reconciliations(company_id, None, None).await? {
            if check.status != "reconciled" {
                problems.push(PositionProblem {
                    kind: "statement".into(),
                    text: format!(
                        "The {} statement to {} does not agree with the books: it closes at {}, the books expect {} (off by {}).",
                        check.bank_account_name,
                        check.period_end,
                        dollars(check.closing_cents),
                        dollars(check.expected_closing_cents),
                        dollars(check.difference_cents)
                    ),
                    page: "bank".into(),
                });
            }
        }
        let connections: Vec<ConnectionState> = sqlx::query_as(
            "SELECT b.name, c.remote_balance_cents, c.expected_balance_cents, c.last_error, b.feed FROM connections c JOIN bank_accounts b ON b.id = c.bank_account_id WHERE b.company_id = ?1",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        for (name, remote, expected, error, feed) in connections {
            let page = if feed == "bank" { "settings" } else { "platforms" };
            if let Some(error) = error {
                problems.push(PositionProblem { kind: "connection".into(), text: format!("The last sync of {name} failed: {error}"), page: page.into() });
            } else if let (Some(remote), Some(expected)) = (remote, expected) {
                if remote != expected {
                    problems.push(PositionProblem {
                        kind: "connection".into(),
                        text: format!("{name} reported a balance of {} at its last sync; the books expect {}.", dollars(remote), dollars(expected)),
                        page: if feed == "bank" { "bank" } else { "platforms" }.into(),
                    });
                }
            }
        }
        let vendors: Vec<(String, String)> =
            sqlx::query_as("SELECT v.name, c.last_error FROM vendor_connections c JOIN vendors v ON v.id = c.vendor_id WHERE v.company_id = ?1 AND c.last_error IS NOT NULL ORDER BY v.name")
                .bind(company_id)
                .fetch_all(&self.pool)
                .await?;
        for (name, error) in vendors {
            problems.push(PositionProblem { kind: "connection".into(), text: format!("Documents could not be fetched from {name}: {error}"), page: "vendors".into() });
        }
        let excluded: Vec<i64> = waiting("excluded").map(|t| t.amount_cents).collect();
        if !excluded.is_empty() {
            problems.push(PositionProblem {
                kind: "excluded".into(),
                text: format!(
                    "{} ({}) excluded from the books. The bank's balance still includes {}.",
                    count(excluded.len() as i64, "bank line is", "bank lines are"),
                    dollars(excluded.iter().sum()),
                    if excluded.len() == 1 { "it" } else { "them" }
                ),
                page: "bank".into(),
            });
        }

        Ok(Position {
            cash_cents,
            net_income_cents,
            unposted_lines: uncategorized + pending,
            unposted_uncategorized: uncategorized,
            unposted_pending: pending,
            unposted_cents,
            cash_with_unposted_cents: cash_cents + unposted_cents,
            net_income_with_unposted_cents: net_income_cents + pending_effect + uncategorized_effect,
            problems,
        })
    }
}
