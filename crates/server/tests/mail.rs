//! A mailbox connected and checked over real IMAP, against a small mail server
//! on this computer that answers the commands the reader sends and records them.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

use skutrix_books_server::mailsend::Smtp;
use skutrix_books_server::mail::{Imap, MailAccess, MailReader};
use skutrix_books_server::secrets::{MemorySecrets, SecretStore};
use skutrix_books_server::{start, Config};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

const PASSWORD: &str = "abcd efgh ijkl mnop";

fn receipt(id: u32, total: &str) -> Vec<u8> {
    format!(
        "From: Apple <no_reply@email.apple.example>\r\nTo: owner@acme.example\r\nSubject: Your receipt from Apple\r\nDate: Tue, 04 Nov 2025 10:00:00 +0000\r\nMessage-ID: <r{id}@apple.example>\r\n\r\nReceipt\r\nOrder ID: MX{id}\r\nBilled to: Acme Inc\r\nApple Developer Program membership ${total}\r\nTotal ${total}\r\nPaid with card ending 0000\r\n"
    )
    .into_bytes()
}

fn newsletter() -> Vec<u8> {
    b"From: News <news@shop.example>\r\nSubject: Your order of ideas\r\nDate: Wed, 05 Nov 2025 10:00:00 +0000\r\nMessage-ID: <n1@shop.example>\r\n\r\nHello! Come and see what is new this season.\r\n".to_vec()
}

type Mail = Arc<Mutex<Vec<(u32, Vec<u8>)>>>;

/// How the server answers the commands that contain the first text, instead of doing them. TAG stands for the command's tag.
type Trouble = Arc<Mutex<Option<(&'static str, &'static str)>>>;

/// Serves `mail` (by UID) to anyone who signs in with the password, and keeps every command it was sent.
fn mail_server(mail: Mail, commands: Arc<Mutex<Vec<String>>>, trouble: Trouble) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"* OK ready\r\n").unwrap();
            let mut line = String::new();
            while { line.clear(); lines.read_line(&mut line).unwrap_or(0) > 0 } {
                let (tag, command) = line.trim_end().split_once(' ').unwrap();
                commands.lock().unwrap().push(command.to_string());
                let verb = command.to_uppercase();
                let all = mail.lock().unwrap().clone();
                let mut reply: Vec<u8> = Vec::new();
                if let Some((_, answer)) = trouble.lock().unwrap().filter(|(to, _)| verb.contains(to)) {
                    stream.write_all(answer.replace("TAG", tag).as_bytes()).unwrap();
                    if answer.contains("TAG") {
                        continue;
                    }
                    break;
                }
                if verb.starts_with("LOGIN") {
                    if !command.contains("\"abcdefghijklmnop\"") {
                        stream.write_all(format!("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n").as_bytes()).unwrap();
                        continue;
                    }
                } else if verb.starts_with("LIST") {
                    reply.extend(b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\All \\HasNoChildren) \"/\" \"Everything\"\r\n");
                } else if verb.starts_with("EXAMINE") {
                    reply.extend(format!("* {} EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n", all.len()).as_bytes());
                } else if verb.starts_with("CAPABILITY") {
                    reply.extend(b"* CAPABILITY IMAP4rev1\r\n");
                } else if verb.starts_with("UID SEARCH") {
                    let from: u32 = verb.split_whitespace().nth(3).and_then(|range| range.split(':').next()?.parse().ok()).unwrap();
                    let found: Vec<String> = all.iter().filter(|(uid, _)| *uid >= from).map(|(uid, _)| uid.to_string()).collect();
                    reply.extend(format!("* SEARCH {}\r\n", found.join(" ")).as_bytes());
                } else if verb.starts_with("UID FETCH") {
                    let wanted: Vec<u32> = verb.split_whitespace().nth(2).unwrap().split(',').map(|uid| uid.parse().unwrap()).collect();
                    for (n, (uid, bytes)) in all.iter().enumerate().filter(|(_, (uid, _))| wanted.contains(uid)) {
                        if verb.contains("RFC822.SIZE") {
                            reply.extend(format!("* {} FETCH (UID {uid} RFC822.SIZE {})\r\n", n + 1, bytes.len()).as_bytes());
                        } else {
                            reply.extend(format!("* {} FETCH (UID {uid} BODY[] {{{}}}\r\n", n + 1, bytes.len()).as_bytes());
                            reply.extend(bytes);
                            reply.extend(b")\r\n");
                        }
                    }
                }
                reply.extend(format!("{tag} OK done\r\n").as_bytes());
                stream.write_all(&reply).unwrap();
                if verb.starts_with("LOGOUT") {
                    break;
                }
            }
        }
    });
    port
}

#[tokio::test]
async fn a_mailbox_is_read_for_documents_without_changing_it() {
    let mail = Arc::new(Mutex::new(vec![(3, receipt(1, "99.00")), (4, newsletter())]));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let port = mail_server(mail.clone(), commands.clone(), Trouble::default());

    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let config = Config {
        data_dir: dir.path().to_path_buf(),
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        web_dir: None,
        run_harness: false,
        secrets: Some(secrets.clone()),
        connectors: None,
        vendor_feeds: None,
        tax_providers: None,
        mail: Some(Arc::new(Imap::plain_for_tests())),
        smtp: Some(Smtp::plain_for_tests()),
        clis: None,
        shell: None,
        releases: None,
    };
    let running = start(config).await.unwrap();
    let client = Client::new();
    let api = |token: String, method: &'static str, path: String, body: Option<Value>| {
        let request = client.request(method.parse().unwrap(), format!("http://{}/api{path}", running.addr)).bearer_auth(token);
        async move {
            let response = match body {
                Some(body) => request.json(&body),
                None => request,
            }
            .send()
            .await
            .unwrap();
            (response.status(), response.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let ui = running.ui_token.clone();
    let (_, company) = api(ui.clone(), "POST", "/companies".into(), Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await;
    let base = format!("/companies/{}", company["id"]);
    let (_, maker) = api(ui.clone(), "POST", "/tokens".into(), Some(json!({ "role": "maker", "label": "maker" }))).await;
    let maker = maker["token"].as_str().unwrap().to_string();
    let entered = |password: &str| json!({ "address": "Owner@Acme.example", "password": password, "host": "127.0.0.1", "port": port, "since": "2025-09-01" });

    // Only the owner connects a mailbox, and a wrong password connects nothing.
    assert_eq!(api(maker.clone(), "POST", format!("{base}/mailboxes"), Some(entered(PASSWORD))).await.0, StatusCode::FORBIDDEN);
    let (status, refused) = api(ui.clone(), "POST", format!("{base}/mailboxes"), Some(entered("wrong"))).await;
    assert_ne!(status, StatusCode::OK);
    assert!(refused.to_string().contains("did not accept") && !refused.to_string().contains("wrong"), "{refused}");
    assert_eq!(secrets.len(), 0);

    let (status, connected) = api(ui.clone(), "POST", format!("{base}/mailboxes"), Some(entered(PASSWORD))).await;
    assert_eq!(status, StatusCode::OK, "{connected}");
    assert_eq!(connected["address"], "owner@acme.example");
    assert_eq!(secrets.len(), 1);
    // Neither the password nor where it is kept is ever returned.
    assert!(!connected.to_string().contains("abcd") && connected.get("secret_ref").is_none(), "{connected}");
    let id = connected["id"].as_i64().unwrap();

    // The first check keeps the receipt and leaves the newsletter, which the search found but the rules turn down.
    let (status, checked) = api(maker.clone(), "POST", format!("{base}/mailboxes/{id}/check"), None).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!((checked["folder"].as_str(), checked["messages_read"].as_i64(), checked["documents_kept"].as_i64()), (Some("Everything"), Some(2), Some(1)), "{checked}");
    let (_, documents) = api(ui.clone(), "GET", format!("{base}/documents"), None).await;
    let documents = documents.as_array().unwrap();
    assert_eq!(documents.len(), 1, "{documents:?}");
    assert_eq!((documents[0]["source"].as_str(), documents[0]["amount_cents"].as_i64()), (Some("email"), Some(9900)), "{}", documents[0]);
    assert!(documents[0]["source_detail"].as_str().unwrap().contains("Your receipt from Apple"));
    // Nothing that was not kept is listed as turned away.
    let (_, rejections) = api(ui.clone(), "GET", format!("{base}/documents/rejections"), None).await;
    assert_eq!(rejections.as_array().map(Vec::len), Some(0), "{rejections}");

    // The secret store lost the password, as when the app was renamed or moved to another computer.
    secrets.delete(&secrets.names()[0]).unwrap();
    let (_, lost) = api(ui.clone(), "POST", format!("{base}/mailboxes/check"), None).await;
    assert!(lost[0]["error"].as_str().unwrap().contains("Replace password"), "{lost}");
    // Only the owner replaces it, and one that does not open the mailbox is not saved.
    let password = format!("{base}/mailboxes/{id}/password");
    assert_eq!(api(maker.clone(), "POST", password.clone(), Some(json!({ "password": PASSWORD }))).await.0, StatusCode::FORBIDDEN);
    for bad in ["wrong", " "] {
        assert_ne!(api(ui.clone(), "POST", password.clone(), Some(json!({ "password": bad }))).await.0, StatusCode::OK);
    }
    assert_eq!(secrets.len(), 0);
    let (status, replaced) = api(ui.clone(), "POST", password, Some(json!({ "password": PASSWORD }))).await;
    assert_eq!((status, secrets.len()), (StatusCode::OK, 1), "{replaced}");
    assert!(!replaced.to_string().contains("abcd") && replaced["last_error"].is_null(), "{replaced}");
    // What was read before is still on record.
    assert_eq!((replaced["since"].as_str(), replaced["messages"].as_array().map(Vec::len)), (Some("2025-09-01"), Some(1)), "{replaced}");

    // The next check reads only what arrived since, and a document already kept is not kept twice.
    mail.lock().unwrap().extend([(9, receipt(1, "99.00")), (10, receipt(2, "25.00"))]);
    commands.lock().unwrap().clear();
    let (_, again) = api(ui.clone(), "POST", format!("{base}/mailboxes/check"), None).await;
    let again = &again[0]["checked"];
    assert_eq!((again["messages_read"].as_i64(), again["documents_kept"].as_i64(), again["already_kept"].as_i64()), (Some(2), Some(1), Some(1)), "{again}");
    let (_, listed) = api(ui.clone(), "GET", format!("{base}/mailboxes"), None).await;
    assert_eq!(listed[0]["messages"].as_array().map(Vec::len), Some(2), "{listed}");
    assert_eq!(listed[0]["last"]["documents_kept"], 1);

    // The owner deletes one and has the sender ignored. Only the owner or a chat with the owner may do the second.
    let gone = json!({ "ids": [documents[0]["id"], 9999], "note": "not ours" });
    assert_eq!(api(maker.clone(), "POST", format!("{base}/documents/delete"), Some(gone)).await.0, StatusCode::FORBIDDEN);
    let (_, deleted) = api(ui.clone(), "POST", format!("{base}/documents/delete"), Some(json!({ "ids": [documents[0]["id"]], "note": "not ours" }))).await;
    assert_eq!((deleted["deleted"].as_i64(), deleted["left"].as_array().map(Vec::len)), (Some(1), Some(0)), "{deleted}");
    // The same message read again does not bring it back.
    mail.lock().unwrap().push((11, receipt(1, "99.00")));
    let (_, back) = api(ui.clone(), "POST", format!("{base}/mailboxes/check"), None).await;
    assert_eq!((back[0]["checked"]["messages_read"].as_i64(), back[0]["checked"]["documents_kept"].as_i64()), (Some(1), Some(0)), "{back}");
    let rule = json!({ "sender": "Apple.example" });
    assert_eq!(api(maker.clone(), "POST", format!("{base}/mail-ignores"), Some(rule.clone())).await.0, StatusCode::FORBIDDEN);
    assert_ne!(api(ui.clone(), "POST", format!("{base}/mail-ignores"), Some(json!({ "sender": " ", "subject": "" }))).await.0, StatusCode::OK);
    let (_, rules) = api(ui.clone(), "POST", format!("{base}/mail-ignores"), Some(rule)).await;
    assert_eq!(rules[0]["sender"], "@apple.example", "{rules}");
    mail.lock().unwrap().push((12, receipt(3, "31.00")));
    let (_, passed) = api(ui.clone(), "POST", format!("{base}/mailboxes/check"), None).await;
    assert_eq!((passed[0]["checked"]["ignored"].as_i64(), passed[0]["checked"]["documents_kept"].as_i64()), (Some(1), Some(0)), "{passed}");
    let (_, rules) = api(ui.clone(), "POST", format!("{base}/mail-ignores/{}/remove", rules[0]["id"]), None).await;
    assert_eq!(rules.as_array().map(Vec::len), Some(0));
    mail.lock().unwrap().push((13, receipt(4, "32.00")));
    let (_, taken) = api(ui.clone(), "POST", format!("{base}/mailboxes/check"), None).await;
    assert_eq!(taken[0]["checked"]["documents_kept"], 1, "{taken}");

    // The mailbox was only ever opened read-only, and nothing was fetched in a way that marks it read.
    let sent = commands.lock().unwrap().join("\n").to_uppercase();
    assert!(sent.contains("EXAMINE") && sent.contains("UID SEARCH UID 5:*") && sent.contains("BODY.PEEK[]"), "{sent}");
    for changing in ["SELECT", "STORE", "EXPUNGE", "APPEND", "COPY", "MOVE", "DELETE", "BODY[]"] {
        assert!(!sent.contains(changing), "{changing} in {sent}");
    }

    // Disconnecting forgets the password and keeps the documents.
    assert_eq!(api(ui.clone(), "POST", format!("{base}/mailboxes/{id}/disconnect"), None).await.0, StatusCode::OK);
    assert_eq!(secrets.len(), 0);
    let (_, documents) = api(ui.clone(), "GET", format!("{base}/documents"), None).await;
    assert_eq!(documents.as_array().map(Vec::len), Some(2));
    running.stop().await;
}

fn reads(port: u16) -> Result<Vec<u32>, String> {
    let access = MailAccess { host: "127.0.0.1".into(), port, address: "owner@acme.example".into(), password: "abcdefghijklmnop".into() };
    let since = chrono::NaiveDate::from_ymd_opt(2025, 9, 1).unwrap();
    Imap::plain_for_tests().read(&access, since, None, 100).map(|batch| batch.messages.iter().map(|m| m.uid).collect())
}

/// Otherwise the messages would count as read, and the invoices in them would be missed without a word.
#[test]
fn mail_the_server_does_not_hand_over_is_an_error_and_never_an_empty_mailbox() {
    let trouble = Trouble::default();
    let port = mail_server(Arc::new(Mutex::new(vec![(3, receipt(1, "99.00")), (4, newsletter())])), Arc::default(), trouble.clone());
    assert_eq!(reads(port).unwrap(), [3, 4]);

    for command in ["LIST", "EXAMINE", "CAPABILITY", "UID SEARCH", "RFC822.SIZE", "BODY.PEEK"] {
        *trouble.lock().unwrap() = Some((command, "TAG NO Try again later\r\n"));
        assert_eq!(reads(port).unwrap_err(), "the mail server answered: Try again later", "{command}");
        *trouble.lock().unwrap() = Some((command, ""));
        assert_eq!(reads(port).unwrap_err(), "the mail server ended the connection", "{command}");
    }
    // Some of the messages, and then a refusal or silence.
    *trouble.lock().unwrap() = Some(("BODY.PEEK", "* 1 FETCH (UID 3 BODY[] {2}\r\nhi)\r\nTAG NO Too busy\r\n"));
    assert_eq!(reads(port).unwrap_err(), "the mail server answered: Too busy");
    *trouble.lock().unwrap() = Some(("BODY.PEEK", "* 1 FETCH (UID 3 BODY[] {200}\r\nhi"));
    assert!(reads(port).unwrap_err().starts_with("the connection to the mail server broke"));

    *trouble.lock().unwrap() = None;
    assert_eq!(reads(port).unwrap(), [3, 4]);
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn neither_the_password_nor_the_mail_reaches_an_error_or_the_log() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt().with_env_filter(skutrix_books_server::log_filter(Some("trace".into()))).with_writer(move || writer.clone()).init();

    let trouble = Trouble::default();
    let port = mail_server(Arc::new(Mutex::new(vec![(3, receipt(1, "99.00"))])), Arc::default(), trouble.clone());
    assert_eq!(reads(port).unwrap(), [3]);
    *trouble.lock().unwrap() = Some(("BODY.PEEK", "* 1 FETCH (UID 3 BODY[] Developer Program\r\nTAG OK done\r\n"));
    assert_eq!(reads(port).unwrap_err(), "the mail server sent an answer that could not be read");

    tracing::trace!("the log is on");
    let written = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(written.contains("the log is on"));
    assert!(!written.contains("abcdefghijklmnop") && !written.contains("Developer Program"), "{written}");
}

/// Takes mail from anyone who signs in with the password, and keeps each message as it came.
fn outgoing_server(taken: Arc<Mutex<Vec<String>>>) -> u16 {
    use base64::Engine;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let signed_in = base64::engine::general_purpose::STANDARD.encode("\0owner@acme.example\0abcdefghijklmnop");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"220 ready\r\n").unwrap();
            let mut line = String::new();
            let mut message = String::new();
            while { line.clear(); lines.read_line(&mut line).unwrap_or(0) > 0 } {
                let command = line.trim_end();
                let answer = match command.split([' ', ':']).next().unwrap() {
                    "EHLO" => "250-ready\r\n250 AUTH PLAIN\r\n",
                    "AUTH" if command.ends_with(&signed_in) => "235 ok\r\n",
                    "AUTH" => "535 no\r\n",
                    "RCPT" if command.contains("nobody@") => "550 there is no such mailbox\r\n",
                    "MAIL" | "RCPT" => {
                        message.push_str(&line);
                        "250 ok\r\n"
                    }
                    "DATA" => {
                        stream.write_all(b"354 go on\r\n").unwrap();
                        while { line.clear(); lines.read_line(&mut line).unwrap() > 0 && line != ".\r\n" } {
                            message.push_str(&line);
                        }
                        taken.lock().unwrap().push(std::mem::take(&mut message));
                        "250 taken\r\n"
                    }
                    "QUIT" => "221 bye\r\n",
                    _ => "250 ok\r\n",
                };
                if stream.write_all(answer.as_bytes()).is_err() {
                    break;
                }
            }
        }
    });
    port
}

#[tokio::test]
async fn an_issued_invoice_is_sent_by_the_owner_once_sending_is_turned_on() {
    let incoming = mail_server(Mail::default(), Arc::default(), Trouble::default());
    let taken = Arc::new(Mutex::new(Vec::new()));
    let port = outgoing_server(taken.clone());
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let config = Config {
        data_dir: dir.path().to_path_buf(),
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        web_dir: None,
        run_harness: false,
        secrets: Some(secrets.clone()),
        connectors: None,
        vendor_feeds: None,
        tax_providers: None,
        mail: Some(Arc::new(Imap::plain_for_tests())),
        smtp: Some(Smtp::plain_for_tests()),
        clis: None,
        shell: None,
        releases: None,
    };
    let running = start(config).await.unwrap();
    let client = Client::new();
    let call = async |token: &str, method: &str, path: String, body: Value| {
        let request = client.request(method.parse().unwrap(), format!("http://{}/api{path}", running.addr)).bearer_auth(token);
        let response = if method == "GET" { request } else { request.json(&body) }.send().await.unwrap();
        (response.status(), response.json::<Value>().await.unwrap_or(Value::Null))
    };
    let ui = running.ui_token.clone();
    let (_, company) = call(&ui, "POST", "/companies".into(), json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" })).await;
    let base = format!("/companies/{}", company["id"]);
    let (_, maker) = call(&ui, "POST", "/tokens".into(), json!({ "role": "maker", "label": "maker" })).await;
    let maker = maker["token"].as_str().unwrap().to_string();
    let (_, customer) = call(&ui, "POST", format!("{base}/customers"), json!({ "name": "Globex LLC", "email": "pay@globex.example" })).await;
    let draft = json!({ "customer_id": customer["id"], "issue_date": "2026-01-02", "lines": [{ "description": "Consulting", "quantity": 1000, "unit_price_cents": 50_000 }] });
    let (_, invoice) = call(&ui, "POST", format!("{base}/invoices"), draft).await;
    let email = format!("{base}/invoices/{}/email", invoice["id"]);
    assert!(call(&ui, "GET", email.clone(), Value::Null).await.1["error"].as_str().unwrap().contains("issue the invoice"));
    call(&ui, "POST", format!("{base}/invoices/{}/issue", invoice["id"]), json!({})).await;

    let (_, letter) = call(&ui, "GET", email.clone(), Value::Null).await;
    assert_eq!((&letter["to"], &letter["subject"]), (&json!("pay@globex.example"), &json!("Invoice INV-1001 from Acme Inc")));
    let to_send = json!({ "to": letter["to"], "subject": letter["subject"], "body": letter["body"] });
    assert!(call(&ui, "POST", email.clone(), to_send.clone()).await.1["error"].as_str().unwrap().contains("not turned on"));

    // Turning it on tries the password and sends nothing. Only the owner may.
    let (_, mailbox) = call(&ui, "POST", format!("{base}/mailboxes"), json!({ "address": "owner@acme.example", "password": PASSWORD, "host": "127.0.0.1", "port": incoming })).await;
    let on = json!({ "mailbox_id": mailbox["id"], "host": "127.0.0.1", "port": port });
    let sending = format!("{base}/invoice-mail");
    assert_eq!(call(&maker, "POST", sending.clone(), on.clone()).await.0, StatusCode::FORBIDDEN);
    let kept = secrets.get(&secrets.names()[0]).unwrap().unwrap();
    secrets.set(&secrets.names()[0], "another").unwrap();
    let (_, refused) = call(&ui, "POST", sending.clone(), on.clone()).await;
    assert!(refused["error"].as_str().unwrap().contains("did not accept the password") && !refused.to_string().contains("another"), "{refused}");
    secrets.set(&secrets.names()[0], &kept).unwrap();
    let (status, setup) = call(&ui, "POST", sending.clone(), on).await;
    assert_eq!((status, &setup["sending"]["address"]), (StatusCode::OK, &json!("owner@acme.example")), "{setup}");
    assert!(taken.lock().unwrap().is_empty());

    // An assistant cannot send, and what the mail server refuses is not recorded as sent.
    assert_eq!(call(&maker, "POST", email.clone(), to_send.clone()).await.0, StatusCode::FORBIDDEN);
    for (to, says) in [("nobody@globex.example", "no such mailbox"), ("not an address", "name@example.com"), ("", "address")] {
        let mut wrong = to_send.clone();
        wrong["to"] = json!(to);
        let (status, refused) = call(&ui, "POST", email.clone(), wrong).await;
        assert!(status != StatusCode::OK && refused["error"].as_str().unwrap().contains(says), "{refused}");
    }
    assert!(taken.lock().unwrap().is_empty());

    let mut both = to_send.clone();
    both["to"] = json!("pay@globex.example; books@globex.example");
    both["subject"] = json!("Your invoice\r\nBcc: someone@else.example");
    both["copy"] = json!(true);
    let (status, sent) = call(&ui, "POST", email.clone(), both).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!((sent["emails"].as_array().unwrap().len(), &sent["emails"][0]["recipients"]), (1, &json!("pay@globex.example, books@globex.example")));
    let raw = taken.lock().unwrap()[0].clone();
    let recipients: Vec<&str> = raw.lines().filter(|l| l.starts_with("RCPT")).collect();
    assert_eq!(recipients.len(), 3, "{recipients:?}");
    assert!(!raw.lines().any(|l| l.starts_with("Bcc:")), "a subject adds no recipient, and the copy is not told");
    let parsed = mail_parser::MessageParser::default().parse(raw.split_once("From:").map(|(_, rest)| format!("From:{rest}")).unwrap().as_bytes()).unwrap().into_owned();
    assert_eq!(parsed.from().unwrap().first().unwrap().name(), Some("Acme Inc"));
    assert!(parsed.body_text(0).unwrap().contains("$500.00 is due by"));
    let pdf = parsed.attachments().next().unwrap();
    assert!(pdf.decoded().starts_with(b"%PDF"));

    // The next one is a reminder, because the invoice is late.
    assert!(call(&ui, "GET", email.clone(), Value::Null).await.1["subject"].as_str().unwrap().starts_with("Reminder"));
    // Forgetting the mailbox ends sending from it. What was sent stays on record.
    call(&ui, "POST", format!("{base}/mailboxes/{}/disconnect", mailbox["id"]), json!({})).await;
    assert_eq!(call(&ui, "GET", sending, Value::Null).await.1, json!({ "sending": null, "mailboxes": [] }));
    assert_eq!(call(&ui, "GET", format!("{base}/invoices/{}", invoice["id"]), Value::Null).await.1["emails"].as_array().unwrap().len(), 1);
}
