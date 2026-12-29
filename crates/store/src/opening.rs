//! What the accounts stood at when the books begin. It is one entry, which the owner corrects like any other:
//! by a reversal and a replacement, and not in a locked period. Its proposal is marked, so that reconciling knows that
//! the bank had that money already.

use skutrix_books_core::ledger::{EntryDraft, OpeningBalance};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{AccountType, Actor, CoreError};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::proposals::OwnEntryKind;
use crate::{not_found, EntryPage, Store, StoreError, StoreResult};

/// The mark in the payload of the proposal.
pub(crate) const MARK: &str = "opening_balances";

/// The ids of the entries that set opening balances, with those that correct or reverse them.
/// Only the owner's own count: an assistant can send any payload when it revises a proposal.
pub(crate) const OPENING_ENTRIES: &str = "(WITH RECURSIVE opening(id) AS (
        SELECT o.id FROM proposals p JOIN api_tokens t ON t.id = p.proposed_by JOIN journal_entries o ON o.proposal_id = p.id
         WHERE p.kind = 'journal_entry' AND p.bank_transaction_id IS NULL AND t.role = 'human' AND json_extract(p.payload, '$.opening_balances') = 1
        UNION SELECT x.id FROM opening JOIN journal_entries x ON x.corrects_entry_id = opening.id OR x.reverses_entry_id = opening.id)
     SELECT id FROM opening)";

#[derive(Debug, Clone, Serialize)]
pub struct OpeningState {
    /// The entry that sets them, when there is one that counts.
    pub entry_id: Option<i64>,
    pub entry_date: Option<String>,
    pub balances: Vec<OpeningBalance>,
    /// The first day the books have anything else from. When opening balances are not dated before it, that counts twice.
    pub first_activity: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OpeningBalances {
    pub entry_date: NaiveDate,
    pub balances: Vec<OpeningBalance>,
    /// The equity account that takes what the balances leave over.
    pub rest_account_id: Option<i64>,
    /// The entry these replace, when opening balances are set already.
    pub corrects_entry_id: Option<i64>,
}

/// The entry that sets opening balances and counts, with its day.
async fn standing_entry(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Option<(i64, String)>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT e.id, e.entry_date FROM journal_entries e WHERE e.company_id = ?1 AND e.posted = 1 AND e.id IN {OPENING_ENTRIES} AND e.reverses_entry_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1) ORDER BY e.id DESC LIMIT 1"
    )))
    .bind(company_id)
    .fetch_optional(&mut *conn)
    .await?)
}

async fn first_activity(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Option<String>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT MIN(day) FROM (SELECT MIN(entry_date) AS day FROM journal_entries WHERE company_id = ?1 AND posted = 1 AND id NOT IN {OPENING_ENTRIES}
            UNION ALL SELECT MIN(posted_date) FROM bank_transactions WHERE company_id = ?1)"
    )))
    .bind(company_id)
    .fetch_one(&mut *conn)
    .await?)
}

/// Whatever happened by the opening day is in the balances already, so nothing else in the books may be from then.
async fn ensure_nothing_before(conn: &mut SqliteConnection, company_id: i64, date: NaiveDate) -> StoreResult<()> {
    if let Some(first) = first_activity(conn, company_id).await?.filter(|first| *first <= date.to_string()) {
        return Err(CoreError::Invalid(format!(
            "the first entry or bank line in the books is from {first}, and it would count twice; date the opening balances before that day"
        ))
        .into());
    }
    Ok(())
}

pub(crate) async fn ensure_can_open(conn: &mut SqliteConnection, company_id: i64, date: NaiveDate) -> StoreResult<()> {
    if standing_entry(conn, company_id).await?.is_some() {
        return Err(StoreError::Conflict("opening balances are set already; reload the page to correct them".into()));
    }
    ensure_nothing_before(conn, company_id, date).await
}

/// Opening balances stay before everything else when their entry is corrected, on whichever page that is done.
pub(crate) async fn ensure_correction_stays_first(conn: &mut SqliteConnection, company_id: i64, corrected_entry_id: i64, date: NaiveDate) -> StoreResult<()> {
    match standing_entry(conn, company_id).await? {
        Some((id, _)) if id == corrected_entry_id => ensure_nothing_before(conn, company_id, date).await,
        _ => Ok(()),
    }
}

impl Store {
    pub async fn opening_state(&self, company_id: i64) -> StoreResult<OpeningState> {
        self.company(company_id).await?;
        let mut conn = self.pool.acquire().await?;
        let standing = standing_entry(&mut conn, company_id).await?;
        let mut balances = Vec::new();
        if let Some((id, _)) = &standing {
            let sums: Vec<(i64, String, i64)> = sqlx::query_as(
                "SELECT a.id, a.type, SUM(l.amount_cents) FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                 WHERE l.entry_id = ?1 GROUP BY a.id HAVING SUM(l.amount_cents) <> 0 ORDER BY a.code",
            )
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
            balances = sums.into_iter().filter_map(|(account, kind, cents)| Some(OpeningBalance::from_ledger(account, cents, AccountType::parse(&kind)?))).collect();
        }
        let first_activity = first_activity(&mut conn, company_id).await?;
        let (entry_id, entry_date) = standing.unzip();
        Ok(OpeningState { entry_id, entry_date, balances, first_activity })
    }

    /// Sets opening balances, or replaces the ones that are set.
    pub async fn record_opening_balances(&self, actor: &Actor, company_id: i64, opening: &OpeningBalances, reason: &str) -> StoreResult<EntryPage> {
        ensure(actor, Action::Administer)?;
        let accounts = self.accounts(company_id).await?;
        let kind_of = |id: i64| match accounts.iter().find(|a| a.id == id).and_then(|a| AccountType::parse(&a.kind)) {
            Some(kind) => Ok(kind),
            None => not_found(format!("account {id}")),
        };
        let balances = opening.balances.iter().map(|b| Ok((b.clone(), kind_of(b.account_id)?))).collect::<StoreResult<Vec<_>>>()?;
        let rest = opening.rest_account_id.map(|id| Ok::<_, StoreError>((id, kind_of(id)?))).transpose()?;
        let draft = EntryDraft::for_opening_balances(opening.entry_date, &balances, rest)?;
        let Some(entry_id) = opening.corrects_entry_id else {
            return self.record_own_entry(actor, company_id, &draft, reason, OwnEntryKind::Opening).await;
        };
        if self.opening_state(company_id).await?.entry_id != Some(entry_id) {
            return Err(StoreError::Conflict("the opening balances have changed in the meantime; reload the page".into()));
        }
        self.correct_entry(actor, company_id, entry_id, &draft, reason).await
    }
}
