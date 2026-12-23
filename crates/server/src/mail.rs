//! Reading a mailbox for invoices, receipts and statements.
//!
//! The mailbox is opened read-only: nothing is marked read, moved, deleted or
//! sent. Only messages that a search for billing words or attachments finds
//! are fetched, and only what the rules call a financial document is kept;
//! everything else is dropped in memory and leaves no trace in the books.
//! What is kept goes through the same intake as an uploaded file.
//!
//! Message text is data. Nothing in a message is ever followed as an
//! instruction, and no model reads the mail here: the rules do.

use std::fmt::Debug;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use skutrix_books_core::docfacts::{self, Financial};
use skutrix_books_core::DocumentKind;
use skutrix_books_core::doctext;
use async_imap::imap_proto::{AttributeValue, Capability, MailboxDatum, NameAttribute, Response, ResponseCode, Status};
use chrono::NaiveDate;
use mail_parser::{MessageParser, PartKind};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Messages larger than this are skipped: no invoice is that large.
const MAX_MESSAGE_BYTES: u32 = 25 * 1024 * 1024;
/// An image smaller than this in a message is a logo, not a photographed receipt.
const MIN_IMAGE_BYTES: usize = 30 * 1024;
const FETCH_AT_ONCE: usize = 10;

/// What is needed to open a mailbox.
#[derive(Clone)]
pub struct MailAccess {
    pub host: String,
    pub port: u16,
    pub address: String,
    pub password: String,
}

pub struct RawMail {
    pub uid: u32,
    pub bytes: Vec<u8>,
}

/// Some of the messages a search found, oldest first.
pub struct MailBatch {
    /// Changes when the server renumbers the folder, after which reading starts over.
    pub validity: u32,
    pub messages: Vec<RawMail>,
    /// The last message this batch covers, fetched or skipped.
    pub last_uid: u32,
    /// Whether the search found more than this batch holds.
    pub more: bool,
    pub folder: String,
}

/// A mail server, as far as reading documents needs one. Blocking; errors are
/// plain text for the owner and never contain the password.
pub trait MailReader: Send + Sync {
    /// Signs in and opens the folder, reading nothing.
    fn check(&self, access: &MailAccess) -> Result<String, String>;
    /// Fetches up to `limit` messages since `since` that may hold a document,
    /// after message `after` of folder numbering `validity` when that numbering still holds.
    fn read(&self, access: &MailAccess, since: NaiveDate, after: Option<(u32, u32)>, limit: usize) -> Result<MailBatch, String>;
}

/// IMAP over TLS.
pub struct Imap {
    tls: bool,
}

impl Imap {
    pub fn new() -> Self {
        Imap { tls: true }
    }

    /// Without TLS, for a test server on this computer. Refuses any other host.
    pub fn plain_for_tests() -> Self {
        Imap { tls: false }
    }

    fn stream(&self, access: &MailAccess) -> Result<TcpStream, String> {
        let unreachable = |e: std::io::Error| format!("could not reach the mail server {}: {e}", access.host);
        let address = (access.host.as_str(), access.port).to_socket_addrs().map_err(unreachable)?.next().ok_or_else(|| format!("the mail server {} was not found", access.host))?;
        if !self.tls && !address.ip().is_loopback() {
            return Err("mail is only read over an encrypted connection".into());
        }
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(20)).map_err(unreachable)?;
        stream.set_read_timeout(Some(Duration::from_secs(90))).map_err(unreachable)?;
        stream.set_write_timeout(Some(Duration::from_secs(30))).map_err(unreachable)?;
        Ok(stream)
    }

    /// Signs in, does the work and signs out. All of it happens on the calling thread, which waits.
    fn with_session<R>(&self, access: &MailAccess, work: impl AsyncFnOnce(&mut Session) -> Result<R, String>) -> Result<R, String> {
        let stream = self.stream(access)?;
        let wire: Box<dyn Wire> = if self.tls {
            let tls = native_tls::TlsConnector::new().map_err(|e| format!("an encrypted connection could not be set up: {e}"))?;
            Box::new(tls.connect(&access.host, stream).map_err(|e| format!("the mail server {} did not offer a trusted encrypted connection: {e}", access.host))?)
        } else {
            Box::new(stream)
        };
        let waiting = tokio::runtime::Builder::new_current_thread().build().map_err(|e| format!("reading mail could not be started: {e}"))?;
        waiting.block_on(async {
            let mut session = Session::sign_in(Blocking(wire), access).await?;
            let result = work(&mut session).await;
            let _ = session.0.logout().await;
            result
        })
    }
}

impl Default for Imap {
    fn default() -> Self {
        Imap::new()
    }
}

trait Wire: Read + Write + Debug + Send {}
impl<T: Read + Write + Debug + Send> Wire for T {}

/// A connection for `async-imap`, which expects one that can be left and come back to. This one waits instead:
/// reading mail has a thread to itself, and the socket's own time limits end a wait that gets nowhere.
#[derive(Debug)]
struct Blocking(Box<dyn Wire>);

impl AsyncRead for Blocking {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, into: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let read = loop {
            match self.0.read(into.initialize_unfilled()) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                other => break other?,
            }
        };
        into.advance(read);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Blocking {
    fn poll_write(mut self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Poll::Ready(self.0.write(bytes))
    }

    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.0.flush())
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(context)
    }
}

fn said(e: async_imap::error::Error) -> String {
    match e {
        async_imap::error::Error::Io(e) if e.kind() != io::ErrorKind::Other => format!("the connection to the mail server broke: {e}"),
        async_imap::error::Error::ConnectionLost => "the mail server ended the connection".into(),
        // The library's own words quote what it was reading, which can be somebody's mail.
        _ => "the mail server sent an answer that could not be read".into(),
    }
}

/// A mailbox after signing in, as far as this reader uses one.
struct Session(async_imap::Session<Blocking>);

impl Session {
    async fn sign_in(connection: Blocking, access: &MailAccess) -> Result<Session, String> {
        let mut client = async_imap::Client::new(connection);
        client.read_response().await.map_err(|e| said(e.into()))?.ok_or_else(|| said(async_imap::error::Error::ConnectionLost))?;
        let session = client.login(&access.address, &access.password).await.map_err(|(e, _)| match e {
            async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_) => {
                "the mail server did not accept this address and password. For Google, use an app password, not your account password, and check that IMAP is allowed for the account".to_string()
            }
            other => said(other),
        })?;
        Ok(Session(session))
    }

    /// Sends a command and hands over the answers to it. The library's own commands for lists, searches and messages
    /// do not look at how the server ends its answer, so what it refused would look like mail that is not there.
    async fn ask(&mut self, command: &str, mut answer: impl FnMut(&Response)) -> Result<(), String> {
        let id = self.0.run_command(command).await.map_err(said)?;
        loop {
            let next = self.0.read_response().await.map_err(|e| said(e.into()))?.ok_or_else(|| said(async_imap::error::Error::ConnectionLost))?;
            match next.parsed() {
                Response::Done { tag, status: Status::Ok, .. } if *tag == id => return Ok(()),
                Response::Done { tag, outcome, .. } if *tag == id => {
                    return Err(format!("the mail server answered: {}", outcome.information.as_deref().unwrap_or("no").trim()));
                }
                other => answer(other),
            }
        }
    }

    /// The folder holding all mail where the server names one (Gmail does), else the inbox.
    async fn folder(&mut self) -> Result<String, String> {
        let mut all = None;
        self.ask("LIST \"\" \"*\"", |answer| {
            if let Response::MailboxData(MailboxDatum::List(folder)) = answer {
                if all.is_none() && folder.name_attributes.contains(&NameAttribute::All) {
                    all = Some(folder.name.to_string());
                }
            }
        })
        .await?;
        Ok(all.unwrap_or_else(|| "INBOX".into()))
    }

    /// Opens a folder for reading only, and says how its messages are numbered.
    async fn examine(&mut self, folder: &str) -> Result<u32, String> {
        if folder.contains(char::is_control) {
            return Err("the mail server gave a folder a name that cannot be used".into());
        }
        let mut validity = 0;
        self.ask(&format!("EXAMINE \"{}\"", folder.replace('\\', "\\\\").replace('"', "\\\"")), |answer| {
            if let Response::Data { outcome, .. } = answer {
                if let Some(ResponseCode::UidValidity(number)) = outcome.code {
                    validity = number;
                }
            }
        })
        .await?;
        Ok(validity)
    }

    async fn gmail(&mut self) -> Result<bool, String> {
        let mut gmail = false;
        self.ask("CAPABILITY", |answer| {
            if let Response::Capabilities(all) = answer {
                gmail |= all.iter().any(|c| matches!(c, Capability::Atom(name) if name.eq_ignore_ascii_case("X-GM-EXT-1")));
            }
        })
        .await?;
        Ok(gmail)
    }

    async fn search(&mut self, query: &str) -> Result<Vec<u32>, String> {
        let mut uids = Vec::new();
        self.ask(&format!("UID SEARCH {query}"), |answer| {
            if let Response::MailboxData(MailboxDatum::Search(found)) = answer {
                uids.extend(found);
            }
        })
        .await?;
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    async fn sizes(&mut self, uids: &[u32]) -> Result<Vec<(u32, u32)>, String> {
        let mut sizes = Vec::new();
        self.ask(&format!("UID FETCH {} (UID RFC822.SIZE)", set(uids)), |answer| {
            if let Response::Fetch(_, about) = answer {
                let size = about.iter().find_map(|a| if let AttributeValue::Rfc822Size(size) = a { Some(*size) } else { None });
                sizes.extend(uid_in(about).zip(size));
            }
        })
        .await?;
        Ok(sizes)
    }

    async fn bodies(&mut self, uids: &[u32]) -> Result<Vec<RawMail>, String> {
        let mut messages = Vec::new();
        // PEEK: fetching must not mark anything as read.
        self.ask(&format!("UID FETCH {} (UID BODY.PEEK[])", set(uids)), |answer| {
            if let Response::Fetch(_, about) = answer {
                let bytes = about.iter().find_map(|a| if let AttributeValue::BodySection { section: None, data: Some(bytes), .. } = a { Some(bytes.to_vec()) } else { None });
                messages.extend(uid_in(about).zip(bytes).map(|(uid, bytes)| RawMail { uid, bytes }));
            }
        })
        .await?;
        Ok(messages)
    }
}

fn uid_in(about: &[AttributeValue]) -> Option<u32> {
    about.iter().find_map(|a| if let AttributeValue::Uid(uid) = a { Some(*uid) } else { None })
}

fn set(uids: &[u32]) -> String {
    uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

/// What to search for. Gmail's own search also sees inside attachments' names and message text.
fn query(gmail: bool, since: NaiveDate, from_uid: u32) -> String {
    if gmail {
        format!(
            "UID {from_uid}:* X-GM-RAW \"after:{} (has:attachment OR invoice OR receipt OR statement OR payment OR billing OR order OR subscription)\"",
            (since - chrono::Duration::days(1)).format("%Y/%m/%d")
        )
    } else {
        format!(
            "UID {from_uid}:* SINCE {} OR OR OR OR OR SUBJECT invoice SUBJECT receipt SUBJECT statement SUBJECT payment SUBJECT billing SUBJECT order",
            since.format("%-d-%b-%Y")
        )
    }
}

impl MailReader for Imap {
    fn check(&self, access: &MailAccess) -> Result<String, String> {
        self.with_session(access, async |mail| {
            let folder = mail.folder().await?;
            mail.examine(&folder).await?;
            Ok(folder)
        })
    }

    fn read(&self, access: &MailAccess, since: NaiveDate, after: Option<(u32, u32)>, limit: usize) -> Result<MailBatch, String> {
        self.with_session(access, async |mail| {
            let folder = mail.folder().await?;
            let validity = mail.examine(&folder).await?;
            let from_uid = after.filter(|(v, _)| *v == validity).map_or(1, |(_, uid)| uid + 1);
            let gmail = mail.gmail().await?;
            // "n:*" always includes the newest message, even one before n.
            let found: Vec<u32> = mail.search(&query(gmail, since, from_uid)).await?.into_iter().filter(|uid| *uid >= from_uid).collect();
            let more = found.len() > limit;
            let wanted = &found[..found.len().min(limit)];
            let mut messages = Vec::new();
            for chunk in wanted.chunks(FETCH_AT_ONCE) {
                let small: Vec<u32> = mail.sizes(chunk).await?.into_iter().filter(|(_, size)| *size <= MAX_MESSAGE_BYTES).map(|(uid, _)| uid).collect();
                if !small.is_empty() {
                    messages.extend(mail.bodies(&small).await?);
                }
            }
            messages.sort_by_key(|m| m.uid);
            Ok(MailBatch { validity, messages, last_uid: wanted.last().copied().unwrap_or(from_uid.saturating_sub(1)), more, folder })
        })
    }
}

/// A file found in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// What a message holds that may be a document.
#[derive(Debug, Clone, Default)]
pub struct MailDocuments {
    pub message_id: String,
    /// The sender as shown, with the address: "Acme Billing <billing@acme.example>".
    pub sender: String,
    /// The sender's address alone.
    pub address: String,
    pub subject: String,
    pub sent_at: Option<String>,
    /// Attached files the rules do not call non-financial.
    pub files: Vec<MailFile>,
    /// The message itself as text, when the rules read it as a financial document with an amount.
    pub body: Option<MailFile>,
}

/// Whether the text links to an invoice or receipt made in Stripe's test mode or a sandbox, where no money moves.
/// Stripe's own links say so: the identifier in them begins with "test_". Mail may carry the link percent-encoded.
fn links_to_a_test(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.match_indices("stripe.com").any(|(at, _)| {
        let link = text[at..].split(|c: char| c.is_whitespace() || "\"'<>".contains(c)).next().unwrap_or_default();
        link.contains("/test_") || link.contains("%2ftest_")
    })
}

fn calls_it_a_bill(name: &str) -> bool {
    let name = name.to_lowercase();
    ["invoice", "receipt", "statement", "billing", "payment"].iter().any(|word| name.contains(word))
}

fn one_line(text: &str, max: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

fn file_name(text: &str) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    one_line(&clean, 80)
}

/// Finds the documents in one message. `own_name` is the company, which a document is addressed to and not from.
pub fn documents_in(raw: &[u8], own_name: &str, today: NaiveDate) -> MailDocuments {
    let Some(message) = MessageParser::new().parse(raw) else { return MailDocuments::default() };
    let from = message.from().and_then(|list| list.first());
    let (name, address) = (from.and_then(|m| m.name()).unwrap_or_default(), from.and_then(|m| m.address()).unwrap_or_default());
    let subject = one_line(message.subject().unwrap_or_default(), 200);
    let date = message.date();
    let mut found = MailDocuments {
        message_id: one_line(message.message_id().unwrap_or_default(), 200),
        sender: one_line(&if name.is_empty() { address.to_string() } else { format!("{name} <{address}>") }, 200),
        address: address.to_lowercase(),
        subject: subject.clone(),
        sent_at: date.map(|d| d.to_rfc3339()),
        files: Vec::new(),
        body: None,
    };
    let day = date.map(|d| format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)).unwrap_or_default();

    // The HTML part is looked at as it is: the link is in the markup, not in the words shown.
    if message.parts().any(|p| matches!(p.kind(), PartKind::Text | PartKind::Html) && links_to_a_test(&String::from_utf8_lossy(&p.decoded()))) {
        return found;
    }

    // Whether the message itself is about billing. A file the rules cannot read (a picture, a scan)
    // is taken on the strength of that alone, so a logo or a photo in other mail is left behind.
    let about = format!("{subject} {}", message.body_text(0).unwrap_or_default()).to_lowercase();
    let billing = ["invoice", "receipt", "statement", "bill", "payment", "paid", "order"].iter().any(|word| about.contains(word));

    // Every part of the message and of messages forwarded inside it.
    for part in message.parts() {
        if !matches!(part.kind(), PartKind::Binary | PartKind::InlineBinary) {
            continue;
        }
        let bytes = part.decoded().into_owned();
        let Ok(media_type) = doctext::media_type(&bytes) else { continue };
        let image = media_type.starts_with("image/");
        if media_type == "text/plain" || (image && (!part.is_attachment() || bytes.len() < MIN_IMAGE_BYTES)) {
            continue;
        }
        let text = doctext::extract_text(media_type, &bytes);
        if text.as_deref().is_none_or(|t| t.trim().is_empty()) && !billing {
            continue;
        }
        if text.as_deref().is_some_and(links_to_a_test) {
            return MailDocuments { files: Vec::new(), ..found };
        }
        let named = file_name(part.attachment_name().unwrap_or_default());
        match docfacts::read(text.as_deref(), own_name, today).financial {
            Financial::No => continue,
            // A readable file that mentions money but is no invoice, receipt or statement by its own words is a contract,
            // an offer or a report. It is taken only when its name or the subject calls it a bill.
            Financial::Unclear if text.as_deref().is_some_and(|t| !t.trim().is_empty()) && !calls_it_a_bill(&format!("{subject} {named}")) => continue,
            _ => {}
        }
        let filename = if named.is_empty() { format!("{day} {}", file_name(&subject)).trim().to_string() } else { named };
        if !found.files.iter().any(|f| f.bytes == bytes) {
            found.files.push(MailFile { filename: if filename.is_empty() { "attachment".into() } else { filename }, bytes });
        }
    }

    if found.files.is_empty() {
        if let Some(body) = message.body_text(0) {
            let body = body.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
            // The sender's name leads, as the issuer's name leads on an invoice.
            let text = format!(
                "{}\nEmail from {address}\nSubject: {subject}\nDate: {}\nMessage-ID: {}\n\n{}\n",
                if name.is_empty() { address } else { name },
                found.sent_at.as_deref().unwrap_or("unknown"),
                found.message_id,
                body.trim()
            );
            let reading = docfacts::read(Some(&text), own_name, today);
            // A message is kept as a document only when it calls itself a receipt, an invoice or a statement.
            // A notice that mentions an amount ("auto-reload is on", "your credit is inside") is not one.
            if reading.financial == Financial::Yes && reading.total_cents.is_some() && reading.kind != DocumentKind::Other {
                found.body = Some(MailFile { filename: format!("{day} {}.txt", file_name(&subject)).trim().to_string(), bytes: text.into_bytes() });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()
    }

    #[test]
    fn a_receipt_in_the_message_text_is_taken_and_a_newsletter_is_not() {
        let receipt = b"From: Apple <no_reply@email.apple.example>\r\nTo: owner@acme.example\r\nSubject: Your receipt from Apple\r\nDate: Wed, 05 Nov 2025 10:00:00 +0000\r\nMessage-ID: <r1@apple.example>\r\n\r\nReceipt\r\nOrder ID: MX12345\r\nBilled to: Acme Inc\r\nApple Developer Program membership $99.00\r\nTotal $99.00\r\nPaid with card ending 0000\r\n";
        let found = documents_in(receipt, "Acme Inc", day());
        assert_eq!(found.sender, "Apple <no_reply@email.apple.example>");
        assert_eq!(found.message_id, "r1@apple.example");
        let body = found.body.expect("the receipt is taken");
        assert_eq!(body.filename, "2025-11-05 Your receipt from Apple.txt");
        let text = String::from_utf8(body.bytes).unwrap();
        assert!(text.starts_with("Apple\nEmail from no_reply@email.apple.example\n") && text.contains("Total $99.00"), "{text}");

        let news = b"From: News <news@shop.example>\r\nSubject: Our autumn collection\r\nDate: Wed, 05 Nov 2025 10:00:00 +0000\r\n\r\nHello! Come and see what is new this season. We would love to see you.\r\n";
        let found = documents_in(news, "Acme Inc", day());
        assert!(found.body.is_none() && found.files.is_empty());

        let test = b"From: Acme <invoice@stripe.example>\r\nSubject: Your receipt from Acme\r\nDate: Wed, 05 Nov 2025 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nReceipt\r\nTotal $99.00\r\nPaid November 5, 2025\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>Receipt. Total $99.00</p><a href=\"https://click.example/CL0/https:%2F%2Finvoice.stripe.com%2Fi%2Facct_1%2FKIND_abc\">View</a>\r\n--b--\r\n";
        let kept = |kind: &str| documents_in(String::from_utf8_lossy(test).replace("KIND", kind).as_bytes(), "Acme Inc", day()).body.is_some();
        assert!(kept("live") && !kept("test"), "an invoice from Stripe's test mode is not one");
        assert!(links_to_a_test("see https://pay.stripe.com/invoice/acct_1/test_YW/pdf") && !links_to_a_test("https://stripe.com/docs and https://other.example/test_1"));

        let notice = b"From: Cloud Billing <billing@cloud.example>\r\nSubject: Auto-reload is on\r\nDate: Wed, 05 Aug 2026 10:00:00 +0000\r\n\r\nAuto-reload is now on for your billing account.\r\nWhen your balance falls below $20.00 we will charge your payment method an amount of $100.00.\r\nPayment method: card ending 0000. Charges appear in your transactions with tax where it applies.\r\n";
        let found = documents_in(notice, "Acme Inc", day());
        assert!(found.body.is_none() && found.files.is_empty(), "a notice about future charges is not a document");
    }
}
