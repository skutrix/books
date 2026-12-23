//! Connects programs that can only start a local MCP server, such as the
//! Claude desktop app and Cowork, to the Skutrix Books that is already running.
//!
//! The program starts `skutrix-books-app mcp <books folder>` and speaks to it over stdin
//! and stdout, one JSON message per line. Each message goes to the MCP endpoint
//! of the running app, which stays the only one to open the books. Nothing but
//! messages may be written to stdout.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

use crate::port;

/// The environment variable that holds the token, so that it does not show in the list of running programs.
pub const TOKEN_VAR: &str = "SKUTRIX_BOOKS_TOKEN";

struct Bridge {
    http: reqwest::Client,
    books: PathBuf,
    token: String,
    /// Settled by the first message, and sent with the ones after it.
    version: OnceLock<String>,
}

impl Bridge {
    /// Where these books are served right now. Asked every time, so that a restart or another port is followed.
    async fn address(&self) -> Result<String, String> {
        if let Some((port, instance)) = port::running(&self.books) {
            let base = format!("http://127.0.0.1:{port}");
            // Another program, or Skutrix Books with other books, may have the port by now, and must not be sent the token.
            let health = self.http.get(format!("{base}/health")).timeout(Duration::from_secs(3)).send().await;
            if let Ok(response) = health {
                if response.json::<Value>().await.is_ok_and(|v| v["instance"] == instance.as_str()) {
                    return Ok(format!("{base}/mcp"));
                }
            }
        }
        Err(format!("Skutrix Books is not running with the books in {}. Ask the person to open Skutrix Books with these books, then try again.", self.books.display()))
    }

    async fn pass(&self, message: &Value) -> Result<Option<Value>, String> {
        let mut request = self.http.post(self.address().await?).bearer_auth(&self.token).header("Accept", "application/json, text/event-stream").json(message);
        if let Some(version) = self.version.get() {
            request = request.header("MCP-Protocol-Version", version);
        }
        let response = request.send().await.map_err(|e| format!("Skutrix Books did not answer: {e}"))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| format!("Skutrix Books did not finish its answer: {e}"))?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err("Skutrix Books does not accept this token. It may be revoked, or made for other books. Create one in Skutrix Books under Assistants, Connections.".into());
        }
        if !status.is_success() {
            return Err(format!("Skutrix Books answered {status}: {}", text.chars().take(300).collect::<String>()));
        }
        if text.trim().is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&text).map(Some).map_err(|e| format!("Skutrix Books sent something unreadable: {e}"))
    }

    /// Passes one message on. Only a request is owed an answer; for the rest, a failure goes to the log.
    async fn handle(&self, message: Value, out: &UnboundedSender<Value>) {
        let request = message.get("method").and(message.get("id")).cloned();
        match (self.pass(&message).await, request) {
            (Ok(Some(answer)), _) => {
                if message["method"] == "initialize" {
                    if let Some(version) = answer["result"]["protocolVersion"].as_str() {
                        let _ = self.version.set(version.into());
                    }
                }
                let _ = out.send(answer);
            }
            (Ok(None), _) => {}
            (Err(why), Some(id)) => {
                let _ = out.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": why } }));
            }
            (Err(why), None) => eprintln!("{why}"),
        }
    }
}

/// Passes messages between stdin and the running app until the program that started this closes stdin.
pub async fn run(books: &Path) -> anyhow::Result<()> {
    let token = std::env::var(TOKEN_VAR).unwrap_or_default();
    anyhow::ensure!(!token.trim().is_empty(), "{TOKEN_VAR} is not set. Create a token in Skutrix Books under Assistants, Connections.");
    // Only ever talks to this computer, whatever proxy the system uses.
    let http = reqwest::Client::builder().no_proxy().build()?;
    let bridge = Arc::new(Bridge { http, books: books.to_path_buf(), token: token.trim().into(), version: OnceLock::new() });

    let (out, mut answers) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(answer) = answers.recv().await {
            stdout.write_all(format!("{answer}\n").as_bytes()).await?;
            stdout.flush().await?;
        }
        std::io::Result::Ok(())
    });

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut under_way = JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            let _ = out.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "not valid JSON" } }));
            continue;
        };
        if message["method"] == "initialize" {
            // The messages after it depend on the version it settles.
            bridge.handle(message, &out).await;
        } else {
            let (bridge, out) = (bridge.clone(), out.clone());
            under_way.spawn(async move { bridge.handle(message, &out).await });
        }
        while under_way.try_join_next().is_some() {}
    }
    while under_way.join_next().await.is_some() {}
    drop(out);
    writer.await??;
    Ok(())
}
