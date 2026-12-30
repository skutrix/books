//! Mailbox connections: who may connect one, keeping its password in the
//! secret store, checking it for documents, and checking on a schedule.
//!
//! The password is read from the secret store for each check and is sent only
//! to the mail server. It is never logged, returned to a caller, or put in an error.

use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, Role};
use skutrix_books_store::{Description, IntakeOptions, Mailbox, MailboxCheck, MailboxMessage, NewDocument, NewMailbox, Store, StoreResult, SYSTEM_TOKEN_ID};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::connectors::problem;
use crate::mail::{documents_in, MailAccess, MailReader};
use crate::mailsend::Smtp;
use crate::secrets::SecretStore;

/// Mailboxes checked on their own are tried this often.
const AUTO_CHECK_HOURS: i64 = 12;
const MESSAGES_AT_ONCE: usize = 100;
/// One check reads at most this many rounds; the next check carries on from there.
const ROUNDS_PER_CHECK: usize = 30;
/// How far back a new mailbox is read when the owner names no day.
const DEFAULT_DAYS_BACK: i64 = 400;

/// What the owner enters to connect a mailbox.
#[derive(Deserialize)]
pub struct ConnectMailbox {
    pub address: String,
    pub password: String,
    #[serde(default)]
    pub host: String,
    pub port: Option<u16>,
    pub since: Option<NaiveDate>,
}

/// What one check did.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MailSummary {
    pub folder: String,
    /// Messages the search found and this check read.
    pub messages_read: usize,
    pub documents_kept: usize,
    pub matched: usize,
    /// Documents in the mail that were already kept, from the mailbox or elsewhere.
    pub already_kept: usize,
    /// Messages with a document in them that was not taken, because the owner has such mail ignored.
    #[serde(default)]
    pub ignored: usize,
    /// True when the check stopped with messages still unread; the next check carries on.
    pub more_waiting: bool,
    /// True when this check left documents the rules could not place and an assistant was asked to read them.
    #[serde(default)]
    pub assistant_asked: bool,
}

#[derive(Serialize)]
pub struct MailboxStatus {
    #[serde(flatten)]
    pub mailbox: Mailbox,
    pub last: Option<MailSummary>,
    pub messages: Vec<MailboxMessage>,
}

#[derive(Clone)]
pub struct Mailboxes {
    secrets: Arc<dyn SecretStore>,
    reader: Arc<dyn MailReader>,
    pub(crate) smtp: Smtp,
    /// One check at a time: two reading the same mail would offer every file twice.
    busy: Arc<tokio::sync::Mutex<()>>,
}

fn status_of(mailbox: Mailbox, messages: Vec<MailboxMessage>) -> MailboxStatus {
    let last = mailbox.last_summary.as_deref().and_then(|s| serde_json::from_str(s).ok());
    MailboxStatus { mailbox, last, messages }
}

fn password_of(entered: &str) -> StoreResult<String> {
    let password = entered.trim();
    if password.is_empty() {
        return Err(problem("the password is required"));
    }
    // Google shows its app passwords in four groups; the spaces are not part of them.
    let groups: Vec<&str> = password.split_whitespace().collect();
    let grouped = groups.len() == 4 && groups.iter().all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_lowercase()));
    Ok(if grouped { groups.concat() } else { password.to_string() })
}

impl Mailboxes {
    pub fn new(secrets: Arc<dyn SecretStore>, reader: Arc<dyn MailReader>, smtp: Smtp) -> Self {
        Mailboxes { secrets, reader, smtp, busy: Arc::default() }
    }

    pub async fn list(&self, store: &Store, company_id: i64) -> StoreResult<Vec<MailboxStatus>> {
        let mut all = Vec::new();
        for mailbox in store.mailboxes(company_id).await? {
            let messages = store.mailbox_messages(company_id, mailbox.id, 50).await?;
            all.push(status_of(mailbox, messages));
        }
        Ok(all)
    }

    async fn blocking<R: Send + 'static>(&self, work: impl FnOnce(&dyn MailReader) -> Result<R, String> + Send + 'static) -> StoreResult<R> {
        let reader = self.reader.clone();
        tokio::task::spawn_blocking(move || work(reader.as_ref())).await.map_err(|e| problem(format!("reading the mailbox stopped: {e}")))?.map_err(problem)
    }

    /// Checks that the mailbox opens with what was entered, then saves the password in the secret store.
    pub async fn connect(&self, store: &Store, actor: &Actor, company_id: i64, entered: ConnectMailbox) -> StoreResult<MailboxStatus> {
        ensure(actor, Action::Administer)?;
        let address = entered.address.trim().to_lowercase();
        let host = if entered.host.trim().is_empty() { "imap.gmail.com".to_string() } else { entered.host.trim().to_lowercase() };
        let password = password_of(&entered.password)?;
        let new = NewMailbox {
            address: address.clone(),
            host: host.clone(),
            port: entered.port.unwrap_or(993),
            since: entered.since.unwrap_or_else(|| chrono::Utc::now().date_naive() - chrono::Duration::days(DEFAULT_DAYS_BACK)),
        };
        let access = MailAccess { host, port: new.port, address, password: password.clone() };
        self.blocking(move |reader| reader.check(&access)).await?;
        let mailbox = store.save_mailbox(actor, company_id, &new).await?;
        self.secrets.set(&mailbox.secret_ref, &password).map_err(problem)?;
        Ok(status_of(mailbox, Vec::new()))
    }

    /// Puts a new password in place of the saved one, once the mailbox has opened with it.
    /// What was read before stays read, and the next check carries on from there.
    pub async fn replace_password(&self, store: &Store, actor: &Actor, company_id: i64, id: i64, entered: &str) -> StoreResult<MailboxStatus> {
        ensure(actor, Action::Administer)?;
        let mailbox = store.mailbox(company_id, id).await?;
        let password = password_of(entered)?;
        let access = MailAccess { host: mailbox.host.clone(), port: mailbox.port as u16, address: mailbox.address.clone(), password: password.clone() };
        self.blocking(move |reader| reader.check(&access)).await?;
        self.secrets.set(&mailbox.secret_ref, &password).map_err(problem)?;
        let mailbox = store.mailbox_password_replaced(actor, company_id, id).await?;
        let messages = store.mailbox_messages(company_id, id, 50).await?;
        Ok(status_of(mailbox, messages))
    }

    /// Forgets the mailbox and its password. Documents taken from it stay.
    pub async fn disconnect(&self, store: &Store, actor: &Actor, company_id: i64, id: i64) -> StoreResult<()> {
        let mailbox = store.remove_mailbox(actor, company_id, id).await?;
        self.secrets.delete(&mailbox.secret_ref).map_err(problem)
    }

    /// Reads what is new in the mailbox and takes in the documents found.
    pub async fn check(&self, store: &Store, actor: &Actor, company_id: i64, id: i64) -> StoreResult<MailSummary> {
        ensure(actor, Action::Propose)?;
        let mailbox = store.mailbox(company_id, id).await?;
        let _busy = self.busy.lock().await;
        let result = self.check_connected(store, actor, &mailbox).await;
        let outcome = match &result {
            Ok(summary) => MailboxCheck::Done { cursor: None, summary: serde_json::to_string(summary).unwrap_or_default() },
            Err(error) => MailboxCheck::Failed { error: error.to_string() },
        };
        store.record_mailbox_check(id, &outcome).await?;
        result
    }

    pub(crate) fn password(&self, mailbox: &Mailbox) -> StoreResult<String> {
        self.secrets
            .get(&mailbox.secret_ref)
            .map_err(problem)?
            .ok_or_else(|| problem("the password is no longer in this computer's secret store; choose Replace password in the mailbox's menu, under Settings, Connections"))
    }

    async fn check_connected(&self, store: &Store, actor: &Actor, mailbox: &Mailbox) -> StoreResult<MailSummary> {
        let password = self.password(mailbox)?;
        let access = MailAccess { host: mailbox.host.clone(), port: mailbox.port as u16, address: mailbox.address.clone(), password };
        let since = NaiveDate::parse_from_str(&mailbox.since, "%Y-%m-%d").map_err(|_| problem("the mailbox has no starting day; connect it again"))?;
        let company = store.company_name(mailbox.company_id).await?;
        let today = chrono::Utc::now().date_naive();
        let mut after = mailbox.cursor.as_deref().and_then(|c| c.split_once(':')).and_then(|(v, u)| Some((v.parse().ok()?, u.parse().ok()?)));
        let ignores = store.mail_ignores(mailbox.company_id).await?;
        let mut summary = MailSummary::default();
        for round in 0.. {
            let (reading, resume) = (access.clone(), after);
            let batch = self.blocking(move |reader| reader.read(&reading, since, resume, MESSAGES_AT_ONCE)).await?;
            summary.folder = batch.folder.clone();
            for message in batch.messages {
                summary.messages_read += 1;
                let own = company.clone();
                let found = tokio::task::spawn_blocking(move || documents_in(&message.bytes, &own, today)).await.map_err(|e| problem(format!("a message could not be read: {e}")))?;
                if ignores.iter().any(|i| i.covers(&found.address, &found.subject)) {
                    summary.ignored += usize::from(!found.files.is_empty() || found.body.is_some());
                    continue;
                }
                let mut taken = Vec::new();
                for file in found.files.into_iter().chain(found.body) {
                    let new = NewDocument {
                        filename: file.filename,
                        bytes: file.bytes,
                        source: "email".into(),
                        source_detail: format!("{}: \"{}\" from {}", mailbox.address, found.subject, found.sender),
                        description: Description::default(),
                    };
                    let outcome = store.intake_document(actor, mailbox.company_id, new, IntakeOptions { quiet: true, ..Default::default() }).await?;
                    match (outcome.result, &outcome.document) {
                        ("kept", Some(document)) => {
                            summary.documents_kept += 1;
                            summary.matched += usize::from(!outcome.matched.is_empty());
                            taken.push(format!("#{} {}{}", document.id, document.filename, if outcome.matched.is_empty() { "" } else { " (attached to its payment)" }));
                        }
                        ("duplicate", _) => summary.already_kept += 1,
                        _ => {}
                    }
                }
                if !taken.is_empty() {
                    store.record_mailbox_message(mailbox.id, &found.message_id, &found.sender, &found.subject, found.sent_at.as_deref(), &taken.join("; ")).await?;
                }
            }
            // Saved as it goes, so a long first read that is cut short carries on where it stopped.
            store.set_mailbox_cursor(mailbox.id, &format!("{}:{}", batch.validity, batch.last_uid)).await?;
            after = Some((batch.validity, batch.last_uid));
            summary.more_waiting = batch.more;
            if !batch.more || round + 1 >= ROUNDS_PER_CHECK {
                break;
            }
        }
        // Mail is the least tidy source: what the rules could not place is read by an assistant straight away.
        if summary.documents_kept > summary.matched {
            summary.assistant_asked = store.queue_document_look(mailbox.company_id).await?;
        }
        Ok(summary)
    }

    /// Checks every mailbox of the company. A mailbox that fails does not stop the others.
    pub async fn check_all(&self, store: &Store, actor: &Actor, company_id: i64) -> StoreResult<Vec<serde_json::Value>> {
        let mut results = Vec::new();
        for mailbox in store.mailboxes(company_id).await? {
            results.push(match self.check(store, actor, company_id, mailbox.id).await {
                Ok(summary) => serde_json::json!({ "mailbox": mailbox.address, "checked": summary }),
                Err(error) => serde_json::json!({ "mailbox": mailbox.address, "error": error.to_string() }),
            });
        }
        Ok(results)
    }

    /// Checks every mailbox that is set to be checked on its own and is due.
    pub async fn check_due(&self, store: &Store) {
        let cutoff = (chrono::Utc::now() - chrono::Duration::hours(AUTO_CHECK_HOURS)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let due = match store.mailboxes_due(&cutoff).await {
            Ok(due) => due,
            Err(error) => return tracing::error!(%error, "could not list mailboxes"),
        };
        let system = Actor { token_id: SYSTEM_TOKEN_ID, role: Role::System, label: "scheduled mail check".into(), job_id: None };
        for (company_id, id) in due {
            match self.check(store, &system, company_id, id).await {
                Ok(summary) => tracing::info!(mailbox = id, kept = summary.documents_kept, "mailbox checked"),
                Err(error) => tracing::warn!(mailbox = id, %error, "mailbox check failed"),
            }
        }
    }
}
