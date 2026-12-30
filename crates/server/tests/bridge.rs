//! The bridge for programs that can only start a local MCP server, run as they would run it.

use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use skutrix_books_core::Role;
use skutrix_books_server::{start, Config, Running};
use skutrix_books_store::TokenRequest;
use serde_json::{json, Value};

async fn open(dir: &Path) -> Running {
    start(Config { data_dir: dir.to_path_buf(), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None }).await.unwrap()
}

struct Client(Child, Option<ChildStdin>, BufReader<ChildStdout>);

impl Client {
    fn new(dir: &Path, token: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_skutrix-books-server"))
            .arg("--data-dir")
            .arg(dir)
            .arg("mcp")
            .env("SKUTRIX_BOOKS_TOKEN", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take(), BufReader::new(child.stdout.take().unwrap()));
        Client(child, stdin, stdout)
    }

    fn send(&mut self, message: &str) {
        writeln!(self.1.as_mut().unwrap(), "{message}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.2.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    fn ask(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string());
        let answer = self.read();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    fn hello(&mut self) -> Value {
        self.ask(0, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_reaches_the_running_app_and_follows_it() {
    let dir = tempfile::tempdir().unwrap();
    let running = open(dir.path()).await;
    let token = running.store.issue_token(Role::Interactive, TokenRequest { label: "chat".into(), ..Default::default() }).await.unwrap().token;

    let mut client = Client::new(dir.path(), &token);
    assert_eq!(client.hello()["result"]["serverInfo"]["name"], "skutrix-books");
    client.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let tools = client.ask(1, "tools/list", json!({}));
    assert!(tools["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "get_guide"));
    client.send("not json");
    assert_eq!(client.read()["error"]["code"], -32700);

    // Closed, the app is said to be closed; opened again, on another port, it is found without starting over.
    let before = running.addr;
    running.stop().await;
    drop(running);
    let closed = client.ask(2, "tools/list", json!({}));
    assert!(closed["error"]["message"].as_str().unwrap().contains("not running"), "{closed}");
    // Nor is Skutrix Books with other books on the same port taken for it.
    let elsewhere = tempfile::tempdir().unwrap();
    let config = Config { data_dir: elsewhere.path().to_path_buf(), addr: before, web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None };
    let _other = start(config).await.unwrap();
    let closed = client.ask(2, "tools/list", json!({}));
    assert!(closed["error"]["message"].as_str().unwrap().contains("not running"), "{closed}");
    let running = open(dir.path()).await;
    assert_ne!(running.addr, before);
    assert!(client.ask(3, "tools/list", json!({}))["result"]["tools"].is_array());

    // Everything asked for is answered before it ends with the program that started it.
    client.send(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#);
    client.1.take();
    assert_eq!(client.read()["id"], 4);
    assert!(client.0.wait().unwrap().success());

    let mut stranger = Client::new(dir.path(), "abk_wrong");
    let refused = stranger.hello();
    assert!(refused["error"]["message"].as_str().unwrap().contains("does not accept this token"), "{refused}");
    stranger.1.take();
    stranger.0.wait().unwrap();
}
