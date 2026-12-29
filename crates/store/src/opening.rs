//! What the accounts stood at when the books begin. It is one entry, which the owner makes once and corrects like
//! any other. Its proposal is marked, so that reconciling knows that the bank had that money already.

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
    /// The first day the books have anything from. Opening balances are dated before it.
    pub first_activity: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OpeningBalances {
    pub entry_date: NaiveDate,
    pub balances: Vec<OpeningBalance>,
    /// The equity account that takes what the balances leave over.
    pub rest_account_id: Option<i64>,
}

async fn state(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<OpeningState> {
    let entry_id = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT e.id FROM journal_entries e WHERE e.company_id = ?1 AND e.posted = 1 AND e.id IN {OPENING_ENTRIES} AND e.reverses_entry_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1) ORDER BY e.id DESC LIMIT 1"
    )))
    .bind(company_id)
    .fetch_optional(&mut *conn)
    .await?;
    // Opening balances that were reversed are out of the way.
    let first_activity = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT MIN(day) FROM (SELECT MIN(entry_date) AS day FROM journal_entries WHERE company_id = ?1 AND posted = 1 AND id NOT IN {OPENING_ENTRIES}
            UNION ALL SELECT MIN(posted_date) FROM bank_transactions WHERE company_id = ?1)"
    )))
    .bind(company_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(OpeningState { entry_id, first_activity })
}

/// Whatever happened by the opening day is in the balances already, so nothing in the books may be from then.
pub(crate) async fn ensure_nothing_before(conn: &mut SqliteConnection, company_id: i64, date: NaiveDate) -> StoreResult<()> {
    let state = state(conn, company_id).await?;
    if state.entry_id.is_some() {
        return Err(StoreError::Conflict("the opening balances are set already; correct that entry instead".into()));
    }
    if let Some(first) = state.first_activity.filter(|first| *first <= date.to_string()) {
        return Err(CoreError::Invalid(format!("the books already have entries or bank lines from {first}, which would count twice; date the opening balances before that day")).into());
    }
    Ok(())
}

impl Store {
    pub async fn opening_state(&self, company_id: i64) -> StoreResult<OpeningState> {
        self.company(company_id).await?;
        state(&mut *self.pool.acquire().await?, company_id).await
    }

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
        self.record_own_entry(actor, company_id, &draft, reason, OwnEntryKind::Opening).await
    }
}
