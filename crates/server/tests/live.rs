//! The line between assistants and the app's window: changes, pages, and questions.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skutrix_books_core::{Actor, EntityType, Role, TaxBasis};
use skutrix_books_server::folder::Shell;
use skutrix_books_server::{start, Config, Running};
use reqwest::{Client, Response, StatusCode};
use serde_json::{json, Value};

struct World {
    dir: tempfile::TempDir,
    running: Running,
    client: Client,
    owner: Actor,
    company: i64,
}

/// A window listening for changes.
struct Window {
    response: Response,
    text: String,
}

impl Window {
    async fn next(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some((line, rest)) = self.text.split_once('\n') {
                    let (line, rest) = (line.to_string(), rest.to_string());
                    self.text = rest;
                    if !line.is_empty() {
                        return serde_json::from_str(&line).unwrap();
                    }
                    continue;
                }
                let piece = self.response.chunk().await.unwrap().expect("the stream goes on");
                self.text.push_str(&String::from_utf8_lossy(&piece));
            }
        })
        .await
        .expect("an event within ten seconds")
    }

    async fn next_of(&mut self, kind: &str) -> Value {
        loop {
            let event = self.next().await;
            if event["type"] == kind {
                return event;
            }
        }
    }

    async fn quiet(&mut self) -> bool {
        self.text.is_empty() && tokio::time::timeout(Duration::from_millis(500), self.response.chunk()).await.is_err()
    }
}

/// An app whose window is closed. Notes the pages it is called to.
#[derive(Default)]
struct ClosedApp(Mutex<Vec<Option<String>>>);

impl Shell for ClosedApp {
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
    fn call_owner(&self, page: Option<&str>) {
        self.0.lock().unwrap().push(page.map(String::from));
    }
}

impl World {
    async fn new() -> Arc<Self> {
        Self::with(None).await
    }

    async fn with(shell: Option<Arc<dyn Shell>>) -> Arc<Self> {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { data_dir: dir.path().to_path_buf(), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell, releases: None };
        let running = start(config).await.unwrap();
        let owner = running.store.authenticate(&running.ui_token).await.unwrap().unwrap();
        let company = running.store.create_company(&owner, "Acme Inc", EntityType::CCorp, TaxBasis::Cash).await.unwrap().id;
        Arc::new(World { dir, running, client: Client::new(), owner, company })
    }

    async fn api(&self, token: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("http://{}/api{path}", self.running.addr);
        let mut request = self.client.request(method.parse().unwrap(), url).bearer_auth(token);
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        (response.status(), response.json().await.unwrap_or(Value::Null))
    }

    async fn ui(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.api(&self.running.ui_token, method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
        answer
    }

    async fn window(&self) -> Window {
        let response = self.client.get(format!("http://{}/api/events", self.running.addr)).bearer_auth(&self.running.ui_token).send().await.unwrap();
        let mut window = Window { response, text: String::new() };
        assert_eq!(window.next().await["type"], "hello");
        window
    }

    async fn token(&self, role: Role, label: &str) -> String {
        self.running.store.issue_token(role, skutrix_books_store::TokenRequest { label: label.into(), ..Default::default() }).await.unwrap().token
    }

    async fn mcp(&self, token: &str, method: &str, params: Value) -> Value {
        let response = self
            .client
            .post(format!("http://{}/mcp", self.running.addr))
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-06-18")
            .bearer_auth(token)
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }));
        let text = response.send().await.unwrap().text().await.unwrap();
        serde_json::from_str(text.lines().find_map(|l| l.strip_prefix("data:")).unwrap_or(&text)).unwrap()
    }

    /// Calls a tool. A refusal comes back as text.
    async fn call(&self, token: &str, name: &str, arguments: Value) -> Value {
        let body = self.mcp(token, "tools/call", json!({ "name": name, "arguments": arguments })).await;
        let text = body["result"]["content"][0]["text"].as_str().map(String::from).unwrap_or_else(|| body["error"]["message"].to_string());
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    async fn open_question(&self) -> Value {
        for _ in 0..100 {
            if let Some(first) = self.ui("GET", "/questions", Value::Null).await.as_array().unwrap().first() {
                return first.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no question was asked");
    }

    /// An entry an assistant proposes, by its number.
    async fn proposal(&self, token: &str) -> Value {
        let accounts = self.running.store.accounts(self.company).await.unwrap();
        let id = |code: &str| accounts.iter().find(|a| a.code == code).unwrap().id;
        let entry = json!({ "entry_date": "2026-01-05", "memo": "Hosting", "rationale": "The owner asked for it.", "lines": [{ "account_id": id("6000"), "amount_cents": 500 }, { "account_id": id("1000"), "amount_cents": -500 }] });
        self.call(token, "propose_journal_entry", entry).await["id"].clone()
    }

    async fn no_questions(&self) -> bool {
        self.ui("GET", "/questions", Value::Null).await == json!([])
    }
}

#[tokio::test]
async fn the_window_hears_of_changes_and_opens_what_an_assistant_shows() {
    let w = World::new().await;
    let chat = w.token(Role::Interactive, "Claude").await;
    let refused = w.call(&chat, "show_page", json!({ "page": "home" })).await;
    assert!(refused.as_str().unwrap().contains("window is not open"), "{refused}");

    let mut window = w.window().await;
    assert!(window.quiet().await, "nothing changed yet");
    w.ui("GET", &format!("/companies/{}/accounts", w.company), Value::Null).await;
    assert!(window.quiet().await, "looking changes nothing");
    // A change made anywhere is noticed, here one that did not come through the window's own API.
    let store = &w.running.store;
    store.update_provider_setting(&w.owner, "claude", Default::default()).await.unwrap();
    assert_eq!(window.next().await["type"], "changed");
    assert!(window.quiet().await, "one change is told once");

    w.ui("POST", "/view", json!({ "path": "/journal/12", "title": "Cloudflare" })).await;
    assert_eq!(w.call(&chat, "get_view", json!({})).await, json!({ "page": "journal", "title": "Cloudflare", "entry_id": 12 }));
    let shown = w.call(&chat, "show_page", json!({ "page": "documents", "id": 4, "note": "See the total." })).await;
    assert_eq!(shown["shown"], true, "{shown}");
    assert_eq!(window.next_of("open").await, json!({ "type": "open", "path": "/documents/4", "note": "See the total.", "by": "Claude" }));
    let refused = w.call(&chat, "show_page", json!({ "page": "settings" })).await;
    assert!(refused.as_str().unwrap().contains("page must be one of"), "{refused}");

    // Only the owner's window listens.
    assert_eq!(w.api(&chat, "GET", "/events", Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.api(&chat, "GET", "/questions", Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.api(&chat, "POST", "/questions/1/answer", json!({ "answer": "Yes" })).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_question_opens_a_closed_window_and_a_page_to_show_does_not() {
    let app = Arc::new(ClosedApp::default());
    let w = World::with(Some(app.clone())).await;
    let chat = w.token(Role::Interactive, "Claude").await;
    for (tool, arguments) in [("show_page", json!({ "page": "home" })), ("get_view", json!({}))] {
        let refused = w.call(&chat, tool, arguments).await;
        assert!(refused.as_str().unwrap().contains("window is not open"), "{refused}");
    }
    assert!(app.0.lock().unwrap().is_empty());

    let proposal = w.proposal(&chat).await;
    let asked = {
        let (w, chat, proposal) = (w.clone(), chat.clone(), proposal.clone());
        tokio::spawn(async move { w.call(&chat, "ask_owner", json!({ "question": "Is this right?", "proposal_id": proposal })).await })
    };
    let question = w.open_question().await;
    assert_eq!(*app.0.lock().unwrap(), [Some(format!("/review/{proposal}"))]);
    w.ui("POST", &format!("/questions/{}/answer", question["id"]), json!({ "answer": "Yes" })).await;
    assert_eq!(asked.await.unwrap(), json!({ "status": "answered", "answer": "Yes" }));

    // A server without the app has no window to open.
    let w = World::new().await;
    let chat = w.token(Role::Interactive, "Claude").await;
    let refused = w.call(&chat, "ask_owner", json!({ "question": "Anyone?" })).await;
    assert!(refused.as_str().unwrap().contains("window is not open"), "{refused}");
}

#[tokio::test]
async fn an_assistant_gets_the_owners_answer() {
    let w = World::new().await;
    let _window = w.window().await;
    let chat = w.token(Role::Interactive, "Claude").await;
    let ask = |arguments: Value| {
        let (w, chat) = (w.clone(), chat.clone());
        tokio::spawn(async move { w.call(&chat, "ask_owner", arguments).await })
    };

    let asked = ask(json!({ "question": "Sign in, then press Ready.", "buttons": ["Ready", "Skip"] }));
    let question = w.open_question().await;
    assert_eq!((&question["question"], &question["buttons"], &question["by"]), (&json!("Sign in, then press Ready."), &json!(["Ready", "Skip"]), &json!("Claude")));
    // Nobody else can wait for it.
    let other = w.token(Role::Interactive, "Another").await;
    let refused = w.call(&other, "wait_for_owner", json!({ "question_id": question["id"] })).await;
    assert!(refused.as_str().unwrap().contains("not found"), "{refused}");
    w.ui("POST", &format!("/questions/{}/answer", question["id"]), json!({ "answer": "Ready" })).await;
    assert_eq!(asked.await.unwrap(), json!({ "status": "answered", "answer": "Ready" }));
    assert!(w.no_questions().await);

    let asked = ask(json!({ "question": "Which one?" }));
    let question = w.open_question().await;
    w.ui("POST", &format!("/questions/{}/answer", question["id"]), json!({})).await;
    assert_eq!(asked.await.unwrap()["status"], "dismissed");

    // What the owner does in the app counts as the answer too.
    let proposal = w.proposal(&chat).await;
    let asked = ask(json!({ "question": "Is this right?", "proposal_id": proposal }));
    let question = w.open_question().await;
    assert_eq!(question["path"], format!("/review/{proposal}"));
    w.ui("POST", &format!("/proposals/{proposal}/approve"), json!({ "note": "" })).await;
    assert_eq!(asked.await.unwrap(), json!({ "status": "done", "what": format!("proposal {proposal} is now posted") }));

    // One about nothing is refused and does not stay on screen.
    let refused = ask(json!({ "question": "And this?", "proposal_id": 999 })).await.unwrap();
    assert!(refused.as_str().unwrap().contains("not found") && w.no_questions().await, "{refused}");

    // A question whose asker has lost its access is gone.
    let asked = ask(json!({ "question": "Still there?" }));
    w.open_question().await;
    let token = w.running.store.authenticate(&chat).await.unwrap().unwrap().token_id;
    w.running.store.revoke_token(&w.owner, token).await.unwrap();
    assert!(w.no_questions().await);
    assert_eq!(asked.await.unwrap()["status"], "dismissed", "whoever still waits is let go");
}

#[tokio::test]
async fn what_the_owner_did_is_noticed_even_when_the_books_did_not_say_so_in_time() {
    let w = World::new().await;
    let _window = w.window().await;
    let chat = w.token(Role::Interactive, "Claude").await;
    let proposal = w.proposal(&chat).await;
    let asked = tokio::spawn({
        let (w, chat, proposal) = (w.clone(), chat.clone(), proposal.clone());
        async move { w.call(&chat, "ask_owner", json!({ "question": "Is this right?", "proposal_id": proposal })).await }
    });
    w.open_question().await;
    // The app's own store hears nothing of what is done through another one.
    let other = skutrix_books_store::Store::open(&w.dir.path().join("books.db")).await.unwrap();
    other.approve_proposal(&w.owner, proposal.as_i64().unwrap(), "").await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(20), asked).await.expect("noticed soon").unwrap();
    assert_eq!(answer, json!({ "status": "done", "what": format!("proposal {proposal} is now posted") }));
    other.close().await;
}

#[tokio::test]
async fn only_a_run_the_owner_is_there_for_can_reach_them() {
    let w = World::new().await;
    let store = &w.running.store;
    let guides = |token: String| {
        let w = w.clone();
        async move { w.mcp(&token, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "ask_owner") }
    };
    assert!(guides(w.token(Role::Interactive, "chat").await).await);
    assert!(!guides(w.token(Role::Maker, "maker").await).await && !guides(w.token(Role::Reviewer, "reviewer").await).await);
    for (job, reaches) in [("categorize", false), ("fetch", true)] {
        store.request_job(&w.owner, w.company, job).await.unwrap();
        let run = store.start_next_run().await.unwrap().unwrap();
        assert_eq!(guides(run.token.clone()).await, reaches, "{job}");
        store.finish_run(run.run.id, skutrix_books_core::jobs::JobStatus::Succeeded, None, None, None, "").await.unwrap();
    }
}

#[tokio::test]
async fn the_terminal_is_for_the_window_alone() {
    let w = World::new().await;
    let chat = w.token(Role::Interactive, "chat").await;
    let person = w.token(Role::Human, "script").await;
    for token in [&chat, &person] {
        for (method, path) in [("GET", "/chat"), ("POST", "/chat/start"), ("POST", "/chat/input"), ("GET", "/chat/output?from=0"), ("GET", "/providers")] {
            let body = if path == "/chat/start" { json!({ "cli": "claude", "cols": 80, "rows": 24 }) } else { Value::Null };
            assert_eq!(w.api(token, method, path, body).await.0, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    // Nor can anyone be given the window's kind of token.
    for body in [json!({ "role": "human", "label": "x" }), json!({ "role": "maker", "label": "local-ui" }), json!({ "role": "interactive", "label": "x", "job_id": "chat-1" })] {
        assert_eq!(w.api(&w.running.ui_token, "POST", "/tokens", body).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(w.ui("GET", "/chat", Value::Null).await["state"], "none");
}
