//! The record of a mailbox the app reads documents from, and how its checks
//! went. The password is not stored here: the server keeps it in the
//! operating system's secret store. Reading the mail is the server's part;
//! what it finds goes through the same intake as every other document.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError};
use rand::RngExt;
use serde::Serialize;
use sqlx::FromRow;

use crate::{not_found, now, Store, StoreResult};

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Mailbox {
    pub id: i64,
    pub company_id: i64,
    pub address: String,
    pub host: String,
    pub port: i64,
    /// Mail before this day is never looked at.
    pub since: String,
    /// The name the password is kept under in the secret store. Not the password.
    #[serde(skip)]
    pub secret_ref: String,
    pub auto_check: bool,
    pub connected_at: String,
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
    #[serde(skip)]
    pub cursor: Option<String>,
    /// What the last check that succeeded did, as JSON.
    pub last_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewMailbox {
    pub address: String,
    pub host: String,
    pub port: u16,
    pub since: chrono::NaiveDate,
}

/// A message a document was taken from.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MailboxMessage {
    pub id: i64,
    pub message_id: String,
    pub sender: String,
    pub subject: String,
    pub sent_at: Option<String>,
    pub taken: String,
    pub checked_at: String,
}

/// Mail that documents are never taken from.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MailIgnore {
    pub id: i64,
    /// An address, or `@` and a domain, which covers its subdomains. Empty: any sender.
    pub sender: String,
    /// Words the subject contains. Empty: any subject.
    pub subject: String,
    pub added_by_label: String,
    pub added_at: String,
}

impl MailIgnore {
    pub fn covers(&self, address: &str, subject: &str) -> bool {
        let address = address.trim().to_lowercase();
        let from = match self.sender.strip_prefix('@') {
            Some(domain) => address.rsplit_once('@').is_some_and(|(_, d)| d == domain || d.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))),
            None => self.sender.is_empty() || address == self.sender,
        };
        from && subject.to_lowercase().contains(&self.subject.to_lowercase())
    }
}

/// How a check ended, to be recorded on the mailbox.
#[derive(Debug, Clone)]
pub enum MailboxCheck {
    Done { cursor: Option<String>, summary: String },
    Failed { error: String },
}

const SELECT: &str = "SELECT id, company_id, address, host, port, since, secret_ref, auto_check, connected_at, last_attempt_at,
        last_success_at, last_error, cursor, last_summary FROM mailboxes";

impl Store {
    pub async fn mailboxes(&self, company_id: i64) -> StoreResult<Vec<Mailbox>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} WHERE company_id = ?1 ORDER BY id"))).bind(company_id).fetch_all(&self.pool).await?)
    }

    pub async fn mailbox(&self, company_id: i64, id: i64) -> StoreResult<Mailbox> {
        let found: Option<Mailbox> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} WHERE company_id = ?1 AND id = ?2"))).bind(company_id).bind(id).fetch_optional(&self.pool).await?;
        match found {
            Some(mailbox) => Ok(mailbox),
            None => not_found(format!("mailbox {id}")),
        }
    }

    /// Records that a password was saved for this mailbox. Connecting an address again keeps its
    /// place in the secret store, so the old password is overwritten, and starts reading from `since` again.
    pub async fn save_mailbox(&self, actor: &Actor, company_id: i64, new: &NewMailbox) -> StoreResult<Mailbox> {
        ensure(actor, Action::Administer)?;
        let address = new.address.trim().to_lowercase();
        if !address.contains('@') || address.contains(char::is_whitespace) || new.host.trim().is_empty() {
            return Err(CoreError::Invalid("an email address and the mail server's name are required".into()).into());
        }
        let id: i64 = {
            let _guard = self.write.lock().await;
            let fresh: [u8; 16] = rand::rng().random();
            sqlx::query_scalar(
                "INSERT INTO mailboxes (company_id, address, host, port, since, secret_ref, connected_by, connected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (company_id, address) DO UPDATE SET host = excluded.host, port = excluded.port, since = excluded.since,
                     connected_by = excluded.connected_by, connected_at = excluded.connected_at, last_error = NULL, cursor = NULL
                 RETURNING id",
            )
            .bind(company_id)
            .bind(&address)
            .bind(new.host.trim().to_lowercase())
            .bind(new.port as i64)
            .bind(new.since.to_string())
            .bind(format!("mailbox-{}", hex::encode(fresh)))
            .bind(actor.token_id)
            .bind(now())
            .fetch_one(&self.pool)
            .await?
        };
        self.mailbox(company_id, id).await
    }

    /// Records that the owner saved a new password for this mailbox. Where reading stands is left alone.
    pub async fn mailbox_password_replaced(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<Mailbox> {
        ensure(actor, Action::Administer)?;
        self.mailbox(company_id, id).await?;
        {
            let _guard = self.write.lock().await;
            sqlx::query("UPDATE mailboxes SET connected_by = ?1, connected_at = ?2, last_error = NULL WHERE id = ?3").bind(actor.token_id).bind(now()).bind(id).execute(&self.pool).await?;
        }
        self.mailbox(company_id, id).await
    }

    /// Forgets the mailbox. Returns it so the caller can remove the password from the secret store.
    /// Documents already taken from it stay.
    pub async fn remove_mailbox(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<Mailbox> {
        ensure(actor, Action::Administer)?;
        let mailbox = self.mailbox(company_id, id).await?;
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM mail_sending WHERE mailbox_id = ?1").bind(id).execute(&self.pool).await?;
        sqlx::query("DELETE FROM mailbox_messages WHERE mailbox_id = ?1").bind(id).execute(&self.pool).await?;
        sqlx::query("DELETE FROM mailboxes WHERE id = ?1").bind(id).execute(&self.pool).await?;
        Ok(mailbox)
    }

    pub async fn set_mailbox_auto_check(&self, actor: &Actor, company_id: i64, id: i64, on: bool) -> StoreResult<Mailbox> {
        ensure(actor, Action::Administer)?;
        self.mailbox(company_id, id).await?;
        {
            let _guard = self.write.lock().await;
            sqlx::query("UPDATE mailboxes SET auto_check = ?1 WHERE id = ?2").bind(on).bind(id).execute(&self.pool).await?;
        }
        self.mailbox(company_id, id).await
    }

    pub async fn record_mailbox_check(&self, id: i64, outcome: &MailboxCheck) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        match outcome {
            MailboxCheck::Done { cursor, summary } => {
                sqlx::query("UPDATE mailboxes SET last_attempt_at = ?1, last_success_at = ?1, last_error = NULL, cursor = COALESCE(?2, cursor), last_summary = ?3 WHERE id = ?4")
                    .bind(now())
                    .bind(cursor)
                    .bind(summary)
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
            }
            MailboxCheck::Failed { error } => {
                sqlx::query("UPDATE mailboxes SET last_attempt_at = ?1, last_error = ?2 WHERE id = ?3").bind(now()).bind(error).bind(id).execute(&self.pool).await?;
            }
        }
        Ok(())
    }

    /// Moves the place the next check resumes from, so a long first read survives being interrupted.
    pub async fn set_mailbox_cursor(&self, id: i64, cursor: &str) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE mailboxes SET cursor = ?1 WHERE id = ?2").bind(cursor).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn record_mailbox_message(&self, mailbox_id: i64, message_id: &str, sender: &str, subject: &str, sent_at: Option<&str>, taken: &str) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("INSERT INTO mailbox_messages (mailbox_id, message_id, sender, subject, sent_at, taken, checked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")
            .bind(mailbox_id)
            .bind(message_id)
            .bind(sender)
            .bind(subject)
            .bind(sent_at)
            .bind(taken)
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The messages documents were taken from, newest first.
    pub async fn mailbox_messages(&self, company_id: i64, id: i64, limit: i64) -> StoreResult<Vec<MailboxMessage>> {
        self.mailbox(company_id, id).await?;
        Ok(sqlx::query_as("SELECT id, message_id, sender, subject, sent_at, taken, checked_at FROM mailbox_messages WHERE mailbox_id = ?1 ORDER BY id DESC LIMIT ?2")
            .bind(id)
            .bind(limit.clamp(1, 500))
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn mail_ignores(&self, company_id: i64) -> StoreResult<Vec<MailIgnore>> {
        Ok(sqlx::query_as(
            "SELECT m.id, m.sender, m.subject, t.label AS added_by_label, m.added_at FROM mail_ignores m JOIN api_tokens t ON t.id = m.added_by
              WHERE m.company_id = ?1 ORDER BY m.sender, m.subject",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Takes no more documents from mail of this sender (an address or a domain), with these words in its subject, or both.
    /// Documents already taken stay. Asking for the same thing twice changes nothing.
    pub async fn ignore_mail(&self, actor: &Actor, company_id: i64, sender: &str, subject: &str) -> StoreResult<Vec<MailIgnore>> {
        ensure(actor, Action::IgnoreMail)?;
        self.company_name(company_id).await?;
        let mut sender = sender.trim().to_lowercase();
        let subject = subject.split_whitespace().collect::<Vec<_>>().join(" ");
        if !sender.is_empty() && !sender.contains('@') {
            sender.insert(0, '@');
        }
        if sender.is_empty() && subject.is_empty() {
            return Err(CoreError::Invalid("say whose mail to ignore, or words its subject has".into()).into());
        }
        if !sender.is_empty() && (sender.contains(char::is_whitespace) || sender.matches('@').count() != 1 || !sender.rsplit('@').next().unwrap_or_default().contains('.')) {
            return Err(CoreError::Invalid("the sender must be an email address or a domain, such as billing@example.com or example.com".into()).into());
        }
        if sender.is_empty() && subject.chars().count() < 4 {
            return Err(CoreError::Invalid("a subject alone needs at least four letters, or it would cover too much".into()).into());
        }
        {
            let _guard = self.write.lock().await;
            sqlx::query("INSERT INTO mail_ignores (company_id, sender, subject, added_by, added_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING")
                .bind(company_id)
                .bind(&sender)
                .bind(&subject)
                .bind(actor.token_id)
                .bind(now())
                .execute(&self.pool)
                .await?;
        }
        self.mail_ignores(company_id).await
    }

    /// Takes documents from such mail again, from the next check on.
    pub async fn stop_ignoring_mail(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<Vec<MailIgnore>> {
        ensure(actor, Action::IgnoreMail)?;
        {
            let _guard = self.write.lock().await;
            sqlx::query("DELETE FROM mail_ignores WHERE company_id = ?1 AND id = ?2").bind(company_id).bind(id).execute(&self.pool).await?;
        }
        self.mail_ignores(company_id).await
    }

    /// Mailboxes set to be checked on their own that were last tried before `cutoff`, with the company of each.
    pub async fn mailboxes_due(&self, cutoff: &str) -> StoreResult<Vec<(i64, i64)>> {
        Ok(sqlx::query_as("SELECT company_id, id FROM mailboxes WHERE auto_check = 1 AND (last_attempt_at IS NULL OR last_attempt_at < ?1) ORDER BY id")
            .bind(cutoff)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn company_name(&self, company_id: i64) -> StoreResult<String> {
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM companies WHERE id = ?1").bind(company_id).fetch_optional(&self.pool).await?;
        name.map_or_else(|| not_found(format!("company {company_id}")), Ok)
    }
}
