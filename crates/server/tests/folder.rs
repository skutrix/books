//! The books folder over HTTP: exporting a period, backing up, and opening only once.

use std::collections::BTreeSet;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use skutrix_books_core::Role;
use skutrix_books_server::{start, Config, Running};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

fn config(dir: &Path) -> Config {
    Config { data_dir: dir.to_path_buf(), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None }
}

async fn call(running: &Running, token: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Client::new().request(method.parse().unwrap(), format!("http://{}/api{path}", running.addr)).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    (response.status(), response.json().await.unwrap_or(Value::Null))
}

fn encoded(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// Books with two booked payments, in February and March, each with an invoice.
async fn books(running: &Running) -> i64 {
    let ui = running.ui_token.clone();
    let api = |method: &'static str, path: String, body: Option<Value>| {
        let ui = ui.clone();
        async move {
            let (status, value) = call(running, &ui, method, &path, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {value}");
            value
        }
    };
    let c = api("POST", "/companies".into(), Some(json!({ "name": "Acme: Books/Co", "entity_type": "c_corp", "tax_basis": "cash" }))).await["id"].as_i64().unwrap();
    let accounts = api("GET", format!("/companies/{c}/accounts"), None).await;
    let account = |code: &str| accounts.as_array().unwrap().iter().find(|a| a["code"] == code).unwrap()["id"].as_i64().unwrap();
    for (date, cents, vendor) in [("2026-02-10", 5_000, "Mailer"), ("2026-03-09", 12_000, "Hostco")] {
        let entry = json!({ "entry_date": date, "memo": format!("{vendor} bill"), "lines": [
            { "account_id": account("6000"), "amount_cents": cents, "memo": "" }, { "account_id": account("1000"), "amount_cents": -cents, "memo": "" } ] });
        let proposal = api("POST", format!("/companies/{c}/proposals"), Some(json!({ "kind": "journal_entry", "entry": entry, "rationale": "bill" }))).await;
        let decided = api("POST", format!("/proposals/{}/approve", proposal["id"]), Some(json!({ "note": "" }))).await;
        let entry_id = decided["result_entry_id"].as_i64().unwrap_or_else(|| panic!("not posted: {decided}"));
        let text = format!("{vendor} Inc\nInvoice number {cents}\nInvoice date {date}\nTotal due ${}.00\n", cents / 100);
        let added = api("POST", format!("/companies/{c}/documents"), Some(json!({ "filename": format!("{vendor}.txt"), "content_base64": encoded(&text) }))).await;
        let id = added["document"]["id"].as_i64().unwrap_or_else(|| panic!("not kept: {added}"));
        api("POST", format!("/companies/{c}/documents/{id}/describe"), Some(json!({ "kind": "invoice", "counterparty": vendor, "document_date": date, "amount_cents": cents, "note": "" }))).await;
        let links = api("GET", format!("/companies/{c}/documents/{id}"), None).await["links"].as_array().unwrap().len();
        if links == 0 {
            api("POST", format!("/companies/{c}/documents/{id}/attach"), Some(json!({ "entry_id": entry_id, "note": "" }))).await;
        }
    }
    c
}

async fn export(running: &Running, path: &str) -> zip::ZipArchive<std::io::Cursor<Vec<u8>>> {
    let response = Client::new().get(format!("http://{}/api{path}", running.addr)).bearer_auth(&running.ui_token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    zip::ZipArchive::new(std::io::Cursor::new(response.bytes().await.unwrap().to_vec())).unwrap()
}

fn read(zip: &mut zip::ZipArchive<std::io::Cursor<Vec<u8>>>, name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn a_period_is_exported_with_its_files_in_folders() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(config(dir.path())).await.unwrap();
    let c = books(&running).await;

    let (_, preview) = call(&running, &running.ui_token, "GET", &format!("/companies/{c}/export/preview?from=2026-03-01&to=2026-03-31"), None).await;
    assert_eq!((preview["entries"].as_i64(), preview["documents"].as_i64(), preview["missing_documents"].as_i64()), (Some(1), Some(1), Some(0)), "{preview}");

    let mut zip = export(&running, &format!("/companies/{c}/export?from=2026-03-01&to=2026-03-31")).await;
    let names: BTreeSet<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    let expected = [
        "Acme Books Co books 2026-03-01 to 2026-03-31.xlsx",
        "Files/2026/03/Hostco/2026-03-09 120.00 Hostco.txt",
        "Import/QuickBooks Online journal.csv",
        "Read me.txt",
    ];
    assert_eq!(names, expected.iter().map(|s| s.to_string()).collect());
    assert!(String::from_utf8(read(&mut zip, expected[1])).unwrap().contains("Total due $120.00"));
    let journal = String::from_utf8(read(&mut zip, expected[2])).unwrap();
    assert!(journal.contains(",03/09/2026,") && journal.contains(",120.00,,") && !journal.contains("Mailer"), "{journal}");

    // The workbook opens, has its sheets, links to the file, and carries February into the opening balances.
    let mut book = zip::ZipArchive::new(std::io::Cursor::new(read(&mut zip, expected[0]))).unwrap();
    let sheets = String::from_utf8(read(&mut book, "xl/workbook.xml")).unwrap();
    for sheet in ["Summary", "Journal", "General ledger", "Trial balance", "Profit and loss", "Balance sheet", "Bank lines", "Reconciliations", "Documents", "Attachments", "Without a document", "Approvals", "Accounts", "Banks and platforms", "Vendors", "Rules"] {
        assert!(sheets.contains(&format!("name=\"{sheet}\"")), "{sheet}");
    }
    let lines = String::from_utf8(read(&mut book, "xl/worksheets/sheet2.xml")).unwrap();
    assert!(lines.contains("HYPERLINK(&quot;Files/2026/03/Hostco/2026-03-09 120.00 Hostco.txt&quot;") || lines.contains("HYPERLINK(\"Files/2026/03/Hostco/2026-03-09 120.00 Hostco.txt\""), "{lines}");
    // Entries lead to who approved them, and the ledger leads back to the entries, whose numbers stay numbers.
    assert!(lines.contains("location=\"'Approvals'!A2\"") && lines.contains("<v>2</v>"), "{lines}");
    let ledger = String::from_utf8(read(&mut book, "xl/worksheets/sheet3.xml")).unwrap();
    assert!(ledger.contains("location=\"'Journal'!A2\""), "{ledger}");
    let trial = String::from_utf8(read(&mut book, "xl/worksheets/sheet4.xml")).unwrap();
    assert!(trial.contains("<v>-50</v>") && trial.contains("<v>-170</v>"), "{trial}");

    // Without the files, and with the dates left open.
    let zip = export(&running, &format!("/companies/{c}/export?files=false")).await;
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert!(names.iter().any(|n| n.ends_with("2026-02-10 to 2026-03-09.xlsx")) && !names.iter().any(|n| n.starts_with("Files/")), "{names:?}");

    // Everything: also a document that supports nothing and has no date in the books' span.
    let stray = json!({ "filename": "stray.txt", "content_base64": encoded("Stray Inc\nInvoice number 9\nInvoice date 2024-01-02\nTotal due $9.00\n") });
    assert_eq!(call(&running, &running.ui_token, "POST", &format!("/companies/{c}/documents"), Some(stray)).await.0, StatusCode::OK);
    let count = |zip: zip::ZipArchive<_>| zip.file_names().filter(|n| n.as_ref().unwrap().starts_with("Files/")).count();
    assert_eq!(count(export(&running, &format!("/companies/{c}/export")).await), 2);
    let zip = export(&running, &format!("/companies/{c}/export?everything=true&from=2026-03-01")).await;
    assert!(zip.file_names().any(|n| n.unwrap().ends_with("all books 2026-02-10 to 2026-03-09.xlsx")));
    assert_eq!(count(zip), 3);

    // A file that was altered is left out and named, and the rest is still exported.
    std::fs::write(dir.path().join("documents/Acme Books Co/2026/03/Hostco/2026-03-09 120.00 Hostco.txt"), "Total due $1.00").unwrap();
    let mut zip = export(&running, &format!("/companies/{c}/export")).await;
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert!(names.iter().any(|n| n.contains("Mailer.txt")) && !names.iter().any(|n| n.contains("Hostco.txt")), "{names:?}");
    let workbook = names.iter().find(|n| n.ends_with(".xlsx")).unwrap().clone();
    let mut book = zip::ZipArchive::new(std::io::Cursor::new(read(&mut zip, &workbook))).unwrap();
    assert!(String::from_utf8(read(&mut book, "xl/sharedStrings.xml")).unwrap().contains("has changed since it was kept"));

    // An assistant's token gets none of this.
    let (_, token) = call(&running, &running.ui_token, "POST", "/tokens", Some(json!({ "role": "interactive", "label": "a" }))).await;
    let agent = token["token"].as_str().unwrap();
    for (method, path) in [("GET", format!("/companies/{c}/export")), ("GET", "/folder".into()), ("POST", "/backup/run".into())] {
        assert_eq!(call(&running, agent, method, &path, None).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    let (status, refused) = call(&running, &running.ui_token, "GET", &format!("/companies/{c}/export/preview?from=2026-03-01&to=2026-01-01"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    running.stop().await;
}

#[tokio::test]
async fn the_port_is_chosen_by_the_owner_and_kept_with_the_books() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(config(dir.path())).await.unwrap();
    let ui = running.ui_token.clone();
    let now = running.addr.port();
    let (_, status) = call(&running, &ui, "GET", "/port", None).await;
    assert_eq!((&status["port"], &status["chosen"], &status["desktop"]), (&json!(now), &json!(47615), &json!(false)), "{status}");

    // One that another program has, one that is reserved, and one that browsers refuse.
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = other.local_addr().unwrap().port();
    for bad in [taken, 80, 6000] {
        let (status, refused) = call(&running, &ui, "POST", "/port", Some(json!({ "port": bad }))).await;
        assert!(status == StatusCode::CONFLICT && refused["error"].as_str().unwrap().contains(&format!("Port {bad} cannot be used")), "{refused}");
    }
    assert_eq!(skutrix_books_server::port::saved(dir.path()), 47615);

    // Its own port is not in its way.
    let (status, set) = call(&running, &ui, "POST", "/port", Some(json!({ "port": now }))).await;
    assert!(status == StatusCode::OK && set["chosen"] == now, "{set}");
    drop(other);
    assert_eq!(call(&running, &ui, "POST", "/port", Some(json!({ "port": taken }))).await.0, StatusCode::OK);
    assert_eq!(skutrix_books_server::port::saved(dir.path()), taken);

    let (_, token) = call(&running, &ui, "POST", "/tokens", Some(json!({ "role": "interactive", "label": "a" }))).await;
    assert_eq!(call(&running, token["token"].as_str().unwrap(), "POST", "/port", Some(json!({ "port": now }))).await.0, StatusCode::FORBIDDEN);
    running.stop().await;
}

fn files_under(dir: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.strip_prefix(dir).unwrap().to_path_buf());
            }
        }
    }
    found
}

#[tokio::test]
async fn a_backup_is_a_books_folder_that_can_be_opened() {
    let (dir, cloud) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let running = start(config(dir.path())).await.unwrap();
    let ui = running.ui_token.clone();
    let c = books(&running).await;

    // Not inside the books themselves, and not somewhere that does not exist.
    for bad in [dir.path().join("documents"), cloud.path().join("nowhere")] {
        let (status, _) = call(&running, &ui, "POST", "/backup", Some(json!({ "folder": bad }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{}", bad.display());
    }
    let (status, set) = call(&running, &ui, "POST", "/backup", Some(json!({ "folder": cloud.path() }))).await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert!(set["backup"]["last_at"].is_string() && set["backup"]["last_error"].is_null() && set["desktop"] == false, "{set}");
    let copy = cloud.path().join("Skutrix Books backup");
    assert_eq!(files_under(&copy.join("documents")), files_under(&dir.path().join("documents")));
    assert_eq!(files_under(&copy.join("earlier")).len(), 1);

    // A file that moved in the books moves in the backup. One damaged in the books does not replace the good copy.
    let (_, documents) = call(&running, &ui, "GET", &format!("/companies/{c}/documents"), None).await;
    let find = |name: &str| documents.as_array().unwrap().iter().find(|d| d["filename"] == name).unwrap().clone();
    call(&running, &ui, "POST", &format!("/companies/{c}/documents/{}/describe", find("Mailer.txt")["id"]), Some(json!({ "counterparty": "Mailer Two", "note": "" }))).await;
    assert_eq!(call(&running, &ui, "POST", "/backup/run", None).await.0, StatusCode::OK);
    assert_eq!(files_under(&copy.join("documents")), files_under(&dir.path().join("documents")));
    let hostco = find("Hostco.txt")["stored_path"].as_str().unwrap().to_string();
    std::fs::write(dir.path().join("documents").join(&hostco), "damaged").unwrap();
    call(&running, &ui, "POST", "/backup/run", None).await;
    assert!(std::fs::read_to_string(copy.join("documents").join(&hostco)).unwrap().contains("Total due $120.00"));
    assert!(!files_under(dir.path()).contains(Path::new("backup-in-progress.db")));

    // The books open once at a time.
    let refused = start(config(dir.path())).await.err().unwrap();
    assert!(refused.is::<skutrix_books_server::folder::InUse>(), "{refused}");
    running.stop().await;
    start(config(dir.path())).await.unwrap().stop().await;

    // Other books cannot take over the backup.
    let other_dir = tempfile::tempdir().unwrap();
    let other = start(config(other_dir.path())).await.unwrap();
    let (status, refused) = call(&other, &other.ui_token, "POST", "/backup", Some(json!({ "folder": cloud.path() }))).await;
    assert!(status == StatusCode::CONFLICT && refused["error"].as_str().unwrap().contains("other books"), "{refused}");
    other.stop().await;

    // Copied somewhere and opened, it holds everything, every file intact.
    let home = tempfile::tempdir().unwrap();
    for file in files_under(&copy) {
        std::fs::create_dir_all(home.path().join(&file).parent().unwrap()).unwrap();
        std::fs::copy(copy.join(&file), home.path().join(&file)).unwrap();
    }
    assert!(skutrix_books_server::backup::is_backup(&copy) && !skutrix_books_server::backup::is_backup(home.path()));
    let restored = start(config(home.path())).await.unwrap();
    let (_, chain) = call(&restored, &restored.ui_token, "GET", &format!("/companies/{c}/verify"), None).await;
    assert_eq!((chain["entries"].as_i64(), chain["ok"].as_bool()), (Some(2), Some(true)));
    let (_, problems) = call(&restored, &restored.ui_token, "GET", &format!("/companies/{c}/documents/check"), None).await;
    assert_eq!(problems.as_array().map(Vec::len).or(problems["problems"].as_array().map(Vec::len)), Some(0), "{problems}");
    // It goes on with the backup it came from.
    let (status, set) = call(&restored, &restored.ui_token, "POST", "/backup", Some(json!({ "folder": cloud.path() }))).await;
    assert_eq!(status, StatusCode::OK, "{set}");
    restored.stop().await;
}

/// A stand-in for the desktop app: it answers the save dialog with a file of its own choosing, or not at all.
struct Dialog(std::sync::Mutex<Vec<Option<std::path::PathBuf>>>, std::sync::Mutex<Vec<String>>);

impl skutrix_books_server::folder::Shell for Dialog {
    fn choose_folder(&self, _: &str, _: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
        None
    }
    fn choose_file(&self, _: &str, name: &str) -> Option<std::path::PathBuf> {
        self.1.lock().unwrap().push(format!("ask {name}"));
        self.0.lock().unwrap().remove(0)
    }
    fn open_other_books(&self) -> bool {
        false
    }
    fn restart(&self) {}
    fn reveal(&self, path: &std::path::Path) -> Result<(), String> {
        self.1.lock().unwrap().push(format!("show {}", path.file_name().unwrap().to_string_lossy()));
        Ok(())
    }
    fn licences(&self) -> Option<std::path::PathBuf> {
        Some("Skutrix Books".into())
    }
}

#[tokio::test]
async fn the_owner_alone_is_shown_the_licences_that_came_with_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let dialog = std::sync::Arc::new(Dialog(Default::default(), Default::default()));
    let running = start(Config { shell: Some(dialog.clone()), ..config(dir.path()) }).await.unwrap();
    let show = json!({ "what": "licences" });
    let agent = running.store.issue_token(Role::Interactive, skutrix_books_store::TokenRequest { label: "Claude".into(), ..Default::default() }).await.unwrap().token;
    assert_eq!(call(&running, &agent, "POST", "/folder/reveal", Some(show.clone())).await.0, StatusCode::FORBIDDEN);
    assert!(dialog.1.lock().unwrap().is_empty());
    assert_eq!(call(&running, &running.ui_token, "POST", "/folder/reveal", Some(show)).await.0, StatusCode::OK);
    assert_eq!(*dialog.1.lock().unwrap(), ["show Skutrix Books"]);
}

#[tokio::test]
async fn an_export_is_saved_where_and_as_the_owner_chooses() {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("For the accountant");
    std::fs::create_dir(&to).unwrap();
    let chosen = to.join("My 2026 books.zip");
    std::fs::write(&chosen, "an older one").unwrap();
    let dialog = std::sync::Arc::new(Dialog(vec![None, Some(chosen.clone()), Some(dir.path().join("gone/x.zip"))].into(), Default::default()));
    let running = start(Config { shell: Some(dialog.clone()), ..config(&dir.path().join("books")) }).await.unwrap();
    let c = call(&running, &running.ui_token, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await.1["id"].as_i64().unwrap();
    let save = format!("/companies/{c}/export/save?from=2026-01-01&to=2026-03-31");
    let show = json!({ "what": "export" });
    assert_ne!(call(&running, &running.ui_token, "POST", "/folder/reveal", Some(show.clone())).await.0, StatusCode::OK);

    assert_eq!(call(&running, &running.ui_token, "POST", &save, None).await, (StatusCode::OK, json!({ "path": null })), "the owner changed their mind");
    assert_eq!(std::fs::read(&chosen).unwrap(), b"an older one");

    let (status, saved) = call(&running, &running.ui_token, "POST", &save, None).await;
    assert_eq!((status, saved["path"].as_str().unwrap()), (StatusCode::OK, chosen.to_str().unwrap()));
    assert!(zip::ZipArchive::new(std::fs::File::open(&chosen).unwrap()).unwrap().file_names().any(|n| n.unwrap().ends_with(".xlsx")));
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1, "nothing is left beside it");
    assert_eq!(call(&running, &running.ui_token, "POST", "/folder/reveal", Some(show)).await.0, StatusCode::OK);

    let (status, failed) = call(&running, &running.ui_token, "POST", &save, None).await;
    assert!(status.is_client_error() && failed["error"].as_str().unwrap().contains("could not be saved"), "{failed}");
    let seen = dialog.1.lock().unwrap().clone();
    assert_eq!((seen[0].as_str(), seen[2].as_str()), ("ask Acme Inc books 2026-01-01 to 2026-03-31.zip", "show For the accountant"));
}

#[tokio::test]
async fn an_invoice_is_saved_as_a_pdf_where_the_owner_chooses() {
    let dir = tempfile::tempdir().unwrap();
    let chosen = dir.path().join("Globex.pdf");
    let dialog = std::sync::Arc::new(Dialog(vec![None, Some(chosen.clone())].into(), Default::default()));
    let running = start(Config { shell: Some(dialog.clone()), ..config(&dir.path().join("books")) }).await.unwrap();
    let ui = &running.ui_token;
    let c = call(&running, ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await.1["id"].as_i64().unwrap();
    let customer = call(&running, ui, "POST", &format!("/companies/{c}/customers"), Some(json!({ "name": "Globex LLC" }))).await.1["id"].clone();
    let draft = json!({ "customer_id": customer, "issue_date": "2026-01-02", "lines": [{ "description": "Consulting", "quantity": 1000, "unit_price_cents": 10_000 }] });
    let (status, saved) = call(&running, ui, "POST", &format!("/companies/{c}/invoices"), Some(draft)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let save = format!("/companies/{c}/invoices/{}/pdf/save", saved["id"]);
    assert_eq!(call(&running, ui, "POST", &save, None).await, (StatusCode::OK, json!({ "path": null })), "the owner changed their mind");
    let (status, answer) = call(&running, ui, "POST", &save, None).await;
    assert_eq!((status, answer["path"].as_str()), (StatusCode::OK, chosen.to_str()), "{answer}");
    assert!(std::fs::read(&chosen).unwrap().starts_with(b"%PDF"));
    assert_eq!(dialog.1.lock().unwrap()[0], "ask Draft invoice Globex LLC.pdf");
}
