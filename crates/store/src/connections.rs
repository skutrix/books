//! The record of an account's API connection and how its syncs went. The
//! credentials are not stored here: the server keeps them in the operating
//! system's secret store. Which service is behind a connection follows from
//! the account's feed.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, Feed};
use rand::RngExt;
use serde::Serialize;
use sqlx::FromRow;

use crate::{not_found, now, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Connection {
    pub bank_account_id: i64,
    /// The name the credentials are kept under in the secret store. Not the credentials.
    #[serde(skip)]
    pub secret_ref: String,
    pub credential_hint: String,
    pub credential_warning: Option<String>,
    pub auto_sync: bool,
    pub connected_at: String,
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
    /// Where the next sync resumes, in the connector's own terms.
    #[serde(skip)]
    pub cursor: Option<String>,
    pub remote_balance_cents: Option<i64>,
    pub expected_balance_cents: Option<i64>,
}

/// How a sync ended, to be recorded on the connection.
#[derive(Debug, Clone)]
pub enum SyncOutcome {
    Done { cursor: Option<String>, remote_balance_cents: Option<i64>, expected_balance_cents: Option<i64> },
    Failed { error: String },
}

const SELECT: &str = "SELECT bank_account_id, secret_ref, credential_hint, credential_warning, auto_sync, connected_at, last_attempt_at,
        last_success_at, last_error, cursor, remote_balance_cents, expected_balance_cents FROM connections";

const NOT_CONNECTED: &str = "this account is not connected; the owner connects it in Settings, under Connections";

impl Store {
    /// The feed of an imported account, which decides how its files are read and which service it can connect to.
    pub async fn feed_of(&self, company_id: i64, bank_account_id: i64) -> StoreResult<Feed> {
        let feed: Option<String> = sqlx::query_scalar("SELECT feed FROM bank_accounts WHERE id = ?1 AND company_id = ?2")
            .bind(bank_account_id)
            .bind(company_id)
            .fetch_optional(&self.pool)
            .await?;
        match feed {
            Some(feed) => Feed::parse(&feed).ok_or_else(|| CoreError::Invalid(format!("this version does not know the feed {feed:?}")).into()),
            None => not_found(format!("bank account {bank_account_id}")),
        }
    }

    pub async fn connection(&self, company_id: i64, bank_account_id: i64) -> StoreResult<Option<Connection>> {
        self.feed_of(company_id, bank_account_id).await?;
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} WHERE bank_account_id = ?1"))).bind(bank_account_id).fetch_optional(&self.pool).await?)
    }

    /// Records that credentials were saved for this account. Replaces an earlier connection and
    /// keeps its place in the secret store, so the old credentials are overwritten.
    pub async fn save_connection(&self, actor: &Actor, company_id: i64, bank_account_id: i64, hint: &str, warning: Option<&str>) -> StoreResult<Connection> {
        ensure(actor, Action::Administer)?;
        let feed = self.feed_of(company_id, bank_account_id).await?;
        let _guard = self.write.lock().await;
        let fresh: [u8; 16] = rand::rng().random();
        sqlx::query(
            "INSERT INTO connections (bank_account_id, secret_ref, credential_hint, credential_warning, connected_by, connected_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (bank_account_id) DO UPDATE SET credential_hint = excluded.credential_hint, credential_warning = excluded.credential_warning,
                 connected_by = excluded.connected_by, connected_at = excluded.connected_at, last_error = NULL",
        )
        .bind(bank_account_id)
        .bind(format!("{feed}-{}", hex::encode(fresh)))
        .bind(hint)
        .bind(warning)
        .bind(actor.token_id)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(self.connection(company_id, bank_account_id).await?.expect("the connection was just saved"))
    }

    /// Forgets the connection. Returns it so the caller can remove the credentials from the secret store.
    pub async fn remove_connection(&self, actor: &Actor, company_id: i64, bank_account_id: i64) -> StoreResult<Connection> {
        ensure(actor, Action::Administer)?;
        let Some(connection) = self.connection(company_id, bank_account_id).await? else {
            return Err(StoreError::Conflict(NOT_CONNECTED.into()));
        };
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM connections WHERE bank_account_id = ?1").bind(bank_account_id).execute(&self.pool).await?;
        Ok(connection)
    }

    pub async fn set_auto_sync(&self, actor: &Actor, company_id: i64, bank_account_id: i64, on: bool) -> StoreResult<Connection> {
        ensure(actor, Action::Administer)?;
        if self.connection(company_id, bank_account_id).await?.is_none() {
            return Err(StoreError::Conflict(NOT_CONNECTED.into()));
        }
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE connections SET auto_sync = ?1 WHERE bank_account_id = ?2").bind(on).bind(bank_account_id).execute(&self.pool).await?;
        Ok(self.connection(company_id, bank_account_id).await?.expect("the connection exists"))
    }

    pub async fn record_sync(&self, bank_account_id: i64, outcome: &SyncOutcome) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        match outcome {
            SyncOutcome::Done { cursor, remote_balance_cents, expected_balance_cents } => {
                sqlx::query(
                    "UPDATE connections SET last_attempt_at = ?1, last_success_at = ?1, last_error = NULL,
                            cursor = COALESCE(?2, cursor), remote_balance_cents = ?3, expected_balance_cents = ?4
                     WHERE bank_account_id = ?5",
                )
                .bind(now())
                .bind(cursor)
                .bind(remote_balance_cents)
                .bind(expected_balance_cents)
                .bind(bank_account_id)
                .execute(&self.pool)
                .await?;
            }
            SyncOutcome::Failed { error } => {
                sqlx::query("UPDATE connections SET last_attempt_at = ?1, last_error = ?2 WHERE bank_account_id = ?3")
                    .bind(now())
                    .bind(error)
                    .bind(bank_account_id)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    /// Connections set to sync on their own that were last tried before `cutoff`
    /// (a timestamp as `now()` writes it), with the company each belongs to.
    pub async fn connections_due(&self, cutoff: &str) -> StoreResult<Vec<(i64, i64)>> {
        Ok(sqlx::query_as(
            "SELECT b.company_id, c.bank_account_id FROM connections c JOIN bank_accounts b ON b.id = c.bank_account_id
             WHERE c.auto_sync = 1 AND (c.last_attempt_at IS NULL OR c.last_attempt_at < ?1) ORDER BY c.bank_account_id",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?)
    }
}
