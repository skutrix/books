//! Looking for a newer version and installing it, with stand-ins for GitHub and for the desktop app.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::routing::get;
use axum::Router;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use skutrix_books_server::folder::{Install, Shell};
use skutrix_books_server::updates::{version, COPY};
use skutrix_books_server::{start, Config, Running};

/// Notes what it is asked to do. `broken` stands for a download with a wrong signature.
#[derive(Default)]
struct Desktop {
    broken: bool,
    did: Arc<Mutex<Vec<String>>>,
}

impl Shell for Desktop {
    fn choose_folder(&self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
        None
    }
    fn choose_file(&self, _: &str, _: &str) -> Option<PathBuf> {
        None
    }
    fn open_other_books(&self) -> bool {
        false
    }
    fn restart(&self) {}
    fn reveal(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn can_update(&self) -> bool {
        true
    }
    fn fetch_update(&self, manifest: &str, version: &str) -> Result<Install, String> {
        if self.broken {
            return Err("not signed".into());
        }
        self.did.lock().unwrap().push(format!("fetched {version} from {manifest}"));
        let did = self.did.clone();
        Ok(Box::new(move || did.lock().unwrap().push("installed".into())))
    }
}

struct World {
    dir: tempfile::TempDir,
    running: Running,
    desktop: Arc<Desktop>,
    github: Arc<Mutex<(StatusCode, Value)>>,
}

fn release(tag: &str, beta: bool) -> Value {
    json!({ "tag_name": tag, "prerelease": beta, "body": "## What changed\nFaster.\n\n## Which file\nx", "html_url": format!("https://example.com/{tag}"),
        "assets": [{ "name": "latest.json", "browser_download_url": format!("https://example.com/{tag}/latest.json") }] })
}

impl World {
    async fn new(desktop: Option<Desktop>) -> Self {
        let github = Arc::new(Mutex::new((StatusCode::OK, json!([release("v99.0.0", false), release("v99.1.0-beta.1", true)]))));
        let answers = github.clone();
        let app = Router::new().route("/releases", get(move || async move {
            let (status, body) = answers.lock().unwrap().clone();
            (status, axum::Json(body))
        }));
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let releases = Some(format!("http://{}/releases", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let headless = desktop.is_none();
        let desktop = Arc::new(desktop.unwrap_or_default());
        let shell = (!headless).then(|| desktop.clone() as Arc<dyn Shell>);
        let config = Config { data_dir: dir.path().to_path_buf(), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell, releases };
        World { running: start(config).await.unwrap(), dir, desktop, github }
    }

    async fn call(&self, token: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Client::new().request(method.parse().unwrap(), format!("http://{}/api{path}", self.running.addr)).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        (response.status(), response.json().await.unwrap_or(Value::Null))
    }

    async fn owner(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(&self.running.ui_token, method, path, body).await
    }

    fn did(&self) -> Vec<String> {
        self.desktop.did.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_newer_version_is_found_and_installed_after_the_books_are_copied() {
    let w = World::new(Some(Desktop::default())).await;
    let before = w.owner("GET", "/updates", None).await.1;
    assert_eq!((&before["version"], &before["offer"], &before["checked_at"]), (&json!(version()), &Value::Null, &Value::Null));
    assert_eq!(w.owner("POST", "/updates/install", None).await.0, StatusCode::CONFLICT);

    w.owner("POST", "/updates", Some(json!({ "automatic": true, "betas": false }))).await;
    let found = w.owner("POST", "/updates/check", None).await.1;
    assert_eq!((&found["offer"]["version"], &found["offer"]["notes"], &found["installs"]), (&json!("99.0.0"), &json!("Faster."), &json!(true)));
    let with_betas = w.owner("POST", "/updates", Some(json!({ "automatic": false, "betas": true }))).await.1;
    assert_eq!((&with_betas["offer"]["version"], &with_betas["automatic"]), (&json!("99.1.0-beta.1"), &json!(false)));
    w.owner("POST", "/updates", Some(json!({ "automatic": true, "betas": false }))).await;

    // The copy from an earlier update makes room for the new one.
    std::fs::write(w.dir.path().join(COPY), "old").unwrap();
    assert_eq!(w.owner("POST", "/updates/install", None).await, (StatusCode::OK, json!({ "installing": "99.0.0" })));
    assert_eq!(w.did(), ["fetched 99.0.0 from https://example.com/v99.0.0/latest.json", "installed"]);
    assert!(std::fs::read(w.dir.path().join(COPY)).unwrap().starts_with(b"SQLite format 3"));
}

#[tokio::test]
async fn nothing_is_installed_that_was_not_signed_or_while_an_assistant_works() {
    let w = World::new(Some(Desktop { broken: true, ..Default::default() })).await;
    w.owner("POST", "/updates/check", None).await;
    let (status, answer) = w.owner("POST", "/updates/install", None).await;
    assert_eq!((status, answer["error"].as_str().unwrap().contains("not signed")), (StatusCode::CONFLICT, true));
    assert!(w.did().is_empty() && !w.dir.path().join(COPY).exists());

    let w = World::new(Some(Desktop::default())).await;
    w.owner("POST", "/updates/check", None).await;
    let company = w.owner("POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await.1["id"].as_i64().unwrap();
    let run = w.owner("POST", &format!("/companies/{company}/jobs/categorize/run"), Some(json!({}))).await;
    assert_eq!(run.0, StatusCode::OK, "{}", run.1);
    let started = w.running.store.start_next_run().await.unwrap();
    assert!(started.is_some());
    let (status, answer) = w.owner("POST", "/updates/install", None).await;
    assert_eq!((status, answer["error"].as_str().unwrap().contains("assistant is working")), (StatusCode::CONFLICT, true));
    assert!(w.did().is_empty());
}

#[tokio::test]
async fn a_failed_look_is_told_and_what_was_found_before_stands() {
    let w = World::new(Some(Desktop::default())).await;
    w.owner("POST", "/updates/check", None).await;
    *w.github.lock().unwrap() = (StatusCode::NOT_FOUND, json!({ "message": "Not Found" }));
    let status = w.owner("POST", "/updates/check", None).await.1;
    assert!(status["error"].as_str().unwrap().contains("No published versions"));
    assert!(status["offer"]["version"].is_string() && status["checked_at"].is_string());
}

#[tokio::test]
async fn an_assistant_cannot_look_or_install_and_a_server_without_the_desktop_app_neither() {
    let w = World::new(Some(Desktop::default())).await;
    w.owner("POST", "/updates/check", None).await;
    let agent = w.owner("POST", "/tokens", Some(json!({ "label": "Helper", "role": "interactive" }))).await.1["token"].as_str().unwrap().to_string();
    for (method, path) in [("GET", "/updates"), ("POST", "/updates/check"), ("POST", "/updates/install")] {
        assert_eq!(w.call(&agent, method, path, None).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(w.call(&agent, "POST", "/updates", Some(json!({ "automatic": false, "betas": true }))).await.0, StatusCode::FORBIDDEN);
    assert!(w.did().is_empty());

    let w = World::new(None).await;
    assert_eq!(w.owner("GET", "/updates", None).await.1["desktop"], json!(false));
    assert_eq!(w.owner("POST", "/updates/check", None).await.0, StatusCode::CONFLICT);
    assert_eq!(w.owner("POST", "/updates/install", None).await.0, StatusCode::CONFLICT);
}
