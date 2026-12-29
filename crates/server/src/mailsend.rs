//! Sending an invoice by email, from a mailbox the owner connected. Off until the owner turns it on, and only the
//! owner sends: each email is one they looked at and pressed Send for.
//!
//! The mailbox's password is read from the secret store for each email and goes only to its mail server.

use std::time::Duration;

use skutrix_books_core::invoices::Letter;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::Actor;
use skutrix_books_store::{MailSending, PaperOf, Store, StoreError, StoreResult};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox as Address, Mailboxes as Addresses, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{Message, SmtpTransport, Transport};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{ok, ApiResult, App};
use crate::connectors::problem;
use crate::mail::MailAccess;
use crate::mailboxes::Mailboxes;

/// The port on which a mail server expects an encrypted connection from the start. On any other it is asked to encrypt.
const ENCRYPTED_FROM_START: u16 = 465;
const MOST_RECIPIENTS: usize = 10;

/// SMTP, over TLS.
#[derive(Debug, Clone, Copy)]
pub struct Smtp {
    tls: bool,
}

impl Default for Smtp {
    fn default() -> Self {
        Smtp { tls: true }
    }
}

impl Smtp {
    /// Without TLS, for a test server on this computer. Refuses any other host.
    pub fn plain_for_tests() -> Self {
        Smtp { tls: false }
    }

    fn connection(&self, access: &MailAccess) -> Result<SmtpTransport, String> {
        let tls = if self.tls {
            let parameters = TlsParameters::new(access.host.clone()).map_err(|e| format!("an encrypted connection could not be set up: {e}"))?;
            if access.port == ENCRYPTED_FROM_START { Tls::Wrapper(parameters) } else { Tls::Required(parameters) }
        } else if access.host == "127.0.0.1" {
            Tls::None
        } else {
            return Err("mail is only sent over an encrypted connection".into());
        };
        Ok(SmtpTransport::builder_dangerous(&access.host)
            .port(access.port)
            .tls(tls)
            .credentials(Credentials::new(access.address.clone(), access.password.clone()))
            .timeout(Some(Duration::from_secs(60)))
            .build())
    }

    /// Signs in and sends nothing.
    fn check(&self, access: &MailAccess) -> Result<(), String> {
        match self.connection(access)?.test_connection() {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("the mail server {} did not answer as expected", access.host)),
            Err(e) => Err(said(&access.host, &e)),
        }
    }

    fn send(&self, access: &MailAccess, message: &Message) -> Result<(), String> {
        self.connection(access)?.send(message).map(drop).map_err(|e| {
            let maybe = if e.is_timeout() { " It may have been sent all the same, so look in your sent mail before you try again." } else { "" };
            format!("the email was not sent: {}.{maybe}", said(&access.host, &e))
        })
    }
}

/// What went wrong, for the owner. `lettre` never puts the password in an error.
fn said(host: &str, error: &lettre::transport::smtp::Error) -> String {
    match error.status().map(u16::from) {
        Some(530 | 534 | 535) => format!("{host} did not accept the password. Some services need an app password that may also send mail"),
        _ if error.is_permanent() || error.is_transient() => format!("{host} refused it: {}", std::error::Error::source(error).map_or_else(|| error.to_string(), |e| e.to_string())),
        _ => format!("could not send through {host}: {}", std::error::Error::source(error).map_or_else(|| error.to_string(), |e| e.to_string())),
    }
}

/// Where a mailbox's outgoing mail most likely goes, from where its mail is read.
fn outgoing(host: &str) -> (String, u16) {
    let port = if matches!(host, "outlook.office365.com" | "imap.mail.me.com") { 587 } else { ENCRYPTED_FROM_START };
    match host {
        "outlook.office365.com" => ("smtp.office365.com".into(), port),
        _ => (host.strip_prefix("imap.").map_or_else(|| host.to_string(), |rest| format!("smtp.{rest}")), port),
    }
}

/// One line of an email's head.
fn head_line(what: &str, text: &str) -> StoreResult<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() || text.chars().count() > 200 {
        return Err(problem(format!("{what} is required, and at most 200 characters")));
    }
    Ok(text)
}

/// A mailbox that could send, and through which server.
#[derive(Debug, Serialize)]
pub struct SendingChoice {
    pub mailbox_id: i64,
    pub address: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Serialize)]
pub struct SendingSetup {
    pub sending: Option<MailSending>,
    pub mailboxes: Vec<SendingChoice>,
}

#[derive(Debug, Deserialize)]
pub struct TurnOn {
    pub mailbox_id: i64,
    pub host: String,
    pub port: u16,
}

/// The email as the owner sends it.
#[derive(Debug, Deserialize)]
pub struct Outgoing {
    pub to: String,
    pub subject: String,
    pub body: String,
    /// Also to the mailbox it is sent from.
    #[serde(default)]
    pub copy: bool,
}

impl Mailboxes {
    pub async fn sending_setup(&self, store: &Store, company_id: i64) -> StoreResult<SendingSetup> {
        let mailboxes = store
            .mailboxes(company_id)
            .await?
            .into_iter()
            .map(|m| {
                let (host, port) = outgoing(&m.host);
                SendingChoice { mailbox_id: m.id, address: m.address, host, port }
            })
            .collect();
        Ok(SendingSetup { sending: store.mail_sending(company_id).await?, mailboxes })
    }

    async fn outgoing_access(&self, store: &Store, company_id: i64, mailbox_id: i64, host: &str, port: u16) -> StoreResult<MailAccess> {
        let mailbox = store.mailbox(company_id, mailbox_id).await?;
        let password = self.password(&mailbox)?;
        Ok(MailAccess { host: host.to_string(), port, address: mailbox.address, password })
    }

    async fn over_smtp(&self, work: impl FnOnce(Smtp) -> Result<(), String> + Send + 'static) -> StoreResult<()> {
        let smtp = self.smtp;
        tokio::task::spawn_blocking(move || work(smtp)).await.map_err(|e| problem(format!("sending stopped: {e}")))?.map_err(problem)
    }

    /// Turns sending on, once the server for outgoing mail has accepted the mailbox's password. Nothing is sent.
    pub async fn turn_on_sending(&self, store: &Store, actor: &Actor, company_id: i64, wanted: &TurnOn) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let host = wanted.host.trim().to_lowercase();
        let access = self.outgoing_access(store, company_id, wanted.mailbox_id, &host, wanted.port).await?;
        self.over_smtp(move |smtp| smtp.check(&access)).await?;
        store.set_mail_sending(actor, company_id, wanted.mailbox_id, &host, wanted.port).await
    }

    /// Sends an issued invoice with its PDF, and keeps what was sent with the invoice.
    pub async fn send_invoice(&self, store: &Store, actor: &Actor, company_id: i64, id: i64, email: &Outgoing, today: chrono::NaiveDate) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let Some(sending) = store.mail_sending(company_id).await? else {
            return Err(StoreError::Conflict("sending by email is not turned on; turn it on in the invoice settings".into()));
        };
        // Also refuses a draft and a void invoice.
        store.invoice_letter(company_id, id, today).await?;
        let letter = Letter { subject: head_line("a subject", &email.subject)?, body: email.body.trim().to_string() };
        if letter.body.is_empty() || letter.body.chars().count() > 10_000 {
            return Err(problem("write a message of at most 10,000 characters"));
        }
        let to: Addresses = email.to.trim().trim_end_matches([',', ';']).replace(';', ",").parse().map_err(|_| problem("the address should look like name@example.com; put a comma between several"))?;
        let count = to.iter().count();
        if count == 0 || count > MOST_RECIPIENTS {
            return Err(problem(format!("give 1 to {MOST_RECIPIENTS} addresses")));
        }
        let (filename, pdf) = crate::invoicing::pdf(store, actor, company_id, PaperOf::Invoice(id)).await.map_err(|e| e.0)?;
        let company = store.paper(company_id, PaperOf::Invoice(id)).await?.letterhead.name;
        let address = sending.address.parse().map_err(|_| problem("the mailbox's address cannot send mail"))?;
        let from = Address::new(Some(company), address);
        let mut message = Message::builder().from(from.clone()).mailbox(lettre::message::header::To::from(to.clone())).subject(&letter.subject);
        if email.copy {
            message = message.bcc(from);
        }
        let attached = Attachment::new(filename).body(pdf, ContentType::parse("application/pdf").expect("a valid type"));
        let message = message.multipart(MultiPart::mixed().singlepart(SinglePart::plain(letter.body.clone())).singlepart(attached)).map_err(|e| problem(format!("the email could not be put together: {e}")))?;

        let access = self.outgoing_access(store, company_id, sending.mailbox_id, &sending.host, sending.port as u16).await?;
        self.over_smtp(move |smtp| smtp.send(&access, &message)).await?;
        store.invoice_sent(actor, company_id, id, &sending.address, &to.to_string(), &letter).await
    }
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/companies/{company}/invoice-mail", get(setup).post(turn_on))
        .route("/companies/{company}/invoice-mail/off", post(turn_off))
        .route("/companies/{company}/invoices/{id}/email", get(letter).post(send))
}

async fn setup(State(store): State<App>, Extension(mailboxes): Extension<Mailboxes>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(mailboxes.sending_setup(&store, company).await?)
}

async fn turn_on(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(mailboxes): Extension<Mailboxes>, Path(company): Path<i64>, Json(body): Json<TurnOn>) -> ApiResult<Value> {
    mailboxes.turn_on_sending(&store, &actor, company, &body).await?;
    ok(mailboxes.sending_setup(&store, company).await?)
}

async fn turn_off(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>) -> ApiResult<Value> {
    store.stop_mail_sending(&actor, company).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn letter(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.invoice_letter(company, id, crate::invoicing::today()).await?)
}

async fn send(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(mailboxes): Extension<Mailboxes>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<Outgoing>) -> ApiResult<Value> {
    let today = crate::invoicing::today();
    mailboxes.send_invoice(&store, &actor, company, id, &body, today).await?;
    ok(store.invoice(company, id, today).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outgoing_server_is_guessed_from_the_incoming_one() {
        assert_eq!(outgoing("imap.gmail.com"), ("smtp.gmail.com".into(), 465));
        assert_eq!(outgoing("outlook.office365.com"), ("smtp.office365.com".into(), 587));
        assert_eq!(outgoing("mail.example.com"), ("mail.example.com".into(), 465));
    }

    #[test]
    fn mail_never_leaves_the_computer_unencrypted() {
        let access = MailAccess { host: "smtp.example.com".into(), port: 25, address: "owner@example.com".into(), password: "invented".into() };
        assert!(Smtp::plain_for_tests().check(&access).unwrap_err().contains("encrypted"));
    }
}
