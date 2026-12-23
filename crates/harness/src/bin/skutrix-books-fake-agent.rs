//! A stand-in for an agent CLI, used by the harness tests so they never call
//! a real model. It reads the MCP config the harness wrote, connects with the
//! token inside, and behaves as a simple maker or reviewer.

use std::time::Duration;

use serde_json::{json, Value};

struct Mcp {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl Mcp {
    /// Calls a tool. Returns the parsed result, or the error text.
    async fn call(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-06-18")
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("http {}", response.status()));
        }
        let text = response.text().await.map_err(|e| e.to_string())?;
        let payload = text.lines().find_map(|l| l.strip_prefix("data:")).map(str::trim).unwrap_or(text.as_str());
        let message: Value = serde_json::from_str(payload).map_err(|e| e.to_string())?;
        if let Some(error) = message.get("error") {
            return Err(error.to_string());
        }
        let content = message["result"]["content"][0]["text"].as_str().unwrap_or_default();
        if message["result"]["isError"].as_bool().unwrap_or(false) {
            return Err(content.to_string());
        }
        Ok(serde_json::from_str(content).unwrap_or(Value::String(content.to_string())))
    }
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

/// A chat in a terminal: it says how it was started and what it can reach, repeats what is typed, and ends on "bye".
async fn chat() {
    let config: Value = serde_json::from_str(&std::fs::read_to_string("mcp.json").expect("mcp.json is in the folder")).expect("config is JSON");
    let server = &config["mcpServers"]["skutrix-books"];
    let mcp = Mcp {
        client: reqwest::Client::new(),
        url: server["url"].as_str().expect("url").to_string(),
        token: std::env::var("SKUTRIX_BOOKS_TOKEN").expect("the token is in the environment"),
    };
    println!("placeholder {}", server["headers"]["Authorization"] == "Bearer ${SKUTRIX_BOOKS_TOKEN}");
    println!("role {}", mcp.call("get_guide", json!({})).await.expect("get_guide")["your_role"]);
    println!("resumed {}", std::env::args().any(|a| a == "--continue"));
    println!("model {:?}", arg("--model"));
    println!("effort {:?}", arg("--effort"));
    println!("key {}", std::env::var("SKUTRIX_BOOKS_FAKE_KEY").is_ok());
    println!("ready.");
    for line in std::io::stdin().lines() {
        match line.expect("a line").trim() {
            "bye" => break,
            typed => println!("heard <{typed}>"),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = arg("--mode").unwrap_or_default();
    if mode == "chat" {
        return chat().await;
    }
    let config_path = arg("--mcp-config").expect("--mcp-config is required");
    let config_text = std::fs::read_to_string(&config_path).expect("config file is readable");
    // Lets a test check afterwards that the token it was given no longer works.
    if let Some(copy_to) = arg("--copy-config") {
        std::fs::write(copy_to, &config_text).expect("config copy is writable");
    }
    let mut prompt = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt).expect("prompt arrives on stdin");

    let config: Value = serde_json::from_str(&config_text).expect("config is JSON");
    let server = &config["mcpServers"]["skutrix-books"];
    let mcp = Mcp {
        client: reqwest::Client::new(),
        url: server["url"].as_str().expect("url").to_string(),
        token: server["headers"]["Authorization"].as_str().expect("token").trim_start_matches("Bearer ").to_string(),
    };

    let result = match mode.as_str() {
        "hang" => {
            tokio::time::sleep(Duration::from_secs(600)).await;
            String::new()
        }
        "fail" => {
            eprintln!("simulated crash");
            std::process::exit(3);
        }
        "maker" => {
            let accounts = mcp.call("list_accounts", json!({})).await.expect("list_accounts");
            let fallback = accounts.as_array().unwrap().iter().find(|a| a["code"] == "6900").expect("account 6900")["id"].clone();
            let open = mcp.call("list_bank_transactions", json!({ "status": "uncategorized" })).await.expect("list_bank_transactions");
            let mut proposed = 0;
            for txn in open.as_array().unwrap() {
                let arguments = json!({ "bank_transaction_id": txn["id"], "account_id": fallback, "rationale": "fake agent: default account" });
                mcp.call("propose_categorization", arguments).await.expect("propose_categorization");
                proposed += 1;
            }
            let approve = mcp.call("approve_proposal", json!({ "proposal_id": 1 })).await;
            format!(
                "proposed {proposed}; approve as maker: {}; prompt names maker: {}; model {:?} effort {:?}",
                denied(&approve),
                prompt.contains("MAKER"),
                arg("--model"),
                arg("--effort")
            )
        }
        "reviewer" => {
            let waiting = mcp.call("list_proposals", json!({ "status": "proposed" })).await.expect("list_proposals");
            let mut approved = 0;
            for proposal in waiting.as_array().unwrap() {
                mcp.call("approve_proposal", json!({ "proposal_id": proposal["id"], "note": "fake agent" })).await.expect("approve_proposal");
                approved += 1;
            }
            let propose = mcp.call("propose_rule", json!({ "pattern": "anything", "account_id": 1, "rationale": "x" })).await;
            format!("approved {approved}; propose as reviewer: {}; prompt names reviewer: {}", denied(&propose), prompt.contains("REVIEWER"))
        }
        other => panic!("unknown mode {other:?}"),
    };
    println!("{}", json!({ "type": "result", "is_error": false, "result": result }));
}

fn denied(result: &Result<Value, String>) -> &'static str {
    match result {
        Err(message) if message.contains("unknown tool") => "denied",
        Err(_) => "failed another way",
        Ok(_) => "ALLOWED",
    }
}
