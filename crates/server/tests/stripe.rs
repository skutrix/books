//! Stripe sync against a stand-in for Stripe's API, with keys held in memory
//! instead of the operating system's secret store.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use skutrix_books_core::doctext::extract_text;
use skutrix_books_server::secrets::{MemorySecrets, SecretStore};
use skutrix_books_server::{start, Config, Running};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use reqwest::Client;
use serde_json::{json, Value};

const KEY: &str = "rk_test_an_invented_key_UvWx";
const LINKS_KEY: &str = "rk_test_an_invented_key_for_links";

/// What the stand-in Stripe holds and what it was asked.
#[derive(Default)]
struct Fake {
    key: String,
    /// Oldest first.
    transactions: Vec<Value>,
    pending_cents: i64,
    queries: Vec<HashMap<String, String>>,
    /// Every payment link asked for, and the ones closed.
    links: Vec<HashMap<String, String>>,
    closed: Vec<String>,
    /// What the other addresses answer, by path. A list is an array, and is filtered by nothing.
    objects: HashMap<String, Value>,
    /// Addresses the key has no permission for.
    forbidden: Vec<String>,
}

type Shared = Arc<Mutex<Fake>>;

fn denied(headers: &HeaderMap, fake: &Fake) -> Option<(StatusCode, Json<Value>)> {
    let sent = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
    (sent != format!("Bearer {}", fake.key))
        .then(|| (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "Invalid API Key provided: rk_test_****************UvWx" } }))))
}

async fn list(State(fake): State<Shared>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
    let mut fake = fake.lock().unwrap();
    if let Some(refusal) = denied(&headers, &fake) {
        return refusal;
    }
    fake.queries.push(query.clone());
    let since: i64 = query.get("created[gte]").map(|s| s.parse().unwrap()).unwrap_or(0);
    // Newest first, as Stripe returns them, two to a page so that paging is exercised.
    let mut matching: Vec<&Value> = fake.transactions.iter().rev().filter(|t| t["created"].as_i64().unwrap() >= since).collect();
    if let Some(after) = query.get("starting_after") {
        let position = matching.iter().position(|t| t["id"] == after.as_str()).expect("the cursor is a transaction that was returned");
        matching.drain(..=position);
    }
    let page: Vec<Value> = matching.iter().take(2).map(|t| (*t).clone()).collect();
    (StatusCode::OK, Json(json!({ "object": "list", "has_more": matching.len() > 2, "data": page })))
}

async fn links(State(fake): State<Shared>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let mut fake = fake.lock().unwrap();
    fake.key = LINKS_KEY.into();
    let refusal = denied(&headers, &fake);
    fake.key = KEY.into();
    refusal.unwrap_or((StatusCode::OK, Json(json!({ "object": "list", "data": [] }))))
}

async fn make_link(State(fake): State<Shared>, headers: HeaderMap, Form(form): Form<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
    if let (StatusCode::UNAUTHORIZED, refusal) = links(State(fake.clone()), headers).await {
        return (StatusCode::UNAUTHORIZED, refusal);
    }
    let mut fake = fake.lock().unwrap();
    if form["line_items[0][price_data][unit_amount]"] == "100" {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "The amount is too small." } })));
    }
    fake.links.push(form);
    let id = fake.links.len();
    (StatusCode::OK, Json(json!({ "id": format!("plink_{id}"), "url": format!("https://pay.example.com/{id}") })))
}

async fn close_link(State(fake): State<Shared>, Path(id): Path<String>, Form(form): Form<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(form["active"], "false");
    fake.lock().unwrap().closed.push(id);
    Json(json!({}))
}

async fn balance(State(fake): State<Shared>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let fake = fake.lock().unwrap();
    if let Some(refusal) = denied(&headers, &fake) {
        return refusal;
    }
    let total: i64 = fake.transactions.iter().map(|t| t["net"].as_i64().unwrap()).sum();
    let available = total - fake.pending_cents;
    (
        StatusCode::OK,
        Json(json!({ "object": "balance", "available": [{ "amount": available, "currency": "usd" }], "pending": [{ "amount": fake.pending_cents, "currency": "usd" }] })),
    )
}

/// Any other address: one object, or a list of them.
async fn object(State(fake): State<Shared>, headers: HeaderMap, uri: axum::http::Uri) -> (StatusCode, Json<Value>) {
    let fake = fake.lock().unwrap();
    if let Some(refusal) = denied(&headers, &fake) {
        return refusal;
    }
    if fake.forbidden.iter().any(|path| uri.path().starts_with(path)) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": { "message": "The provided key does not have the required permissions." } })));
    }
    // A list is asked for with a filter, which picks what is kept under it; without one it is empty.
    let wanted = uri.query().unwrap_or_default();
    match fake.objects.get(uri.path()) {
        Some(object) => (StatusCode::OK, Json(object.clone())),
        None => {
            let kept = fake.objects.iter().find(|(name, _)| name.split_once('?').is_some_and(|(path, id)| path == uri.path() && wanted.contains(id)));
            (StatusCode::OK, Json(json!({ "object": "list", "has_more": false, "data": kept.map_or(json!([]), |(_, list)| list.clone()) })))
        }
    }
}

fn transaction(id: &str, kind: &str, amount: i64, fee: i64, created: i64, description: &str) -> Value {
    json!({ "id": id, "object": "balance_transaction", "type": kind, "amount": amount, "fee": fee, "net": amount - fee,
            "currency": "usd", "created": created, "description": description, "source": format!("src_{id}"), "status": "available" })
}

struct World {
    dir: tempfile::TempDir,
    running: Running,
    fake: Shared,
    secrets: Arc<MemorySecrets>,
    client: Client,
}

impl World {
    async fn new() -> Self {
        let fake: Shared = Arc::new(Mutex::new(Fake { key: KEY.into(), ..Default::default() }));
        let app = Router::new().route("/v1/balance_transactions", get(list)).route("/v1/balance", get(balance)).route("/v1/payment_links", get(links).post(make_link)).route("/v1/payment_links/{id}", post(close_link)).fallback(get(object)).with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let stripe = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let config = Config {
            data_dir: dir.path().to_path_buf(),
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            web_dir: None,
            run_harness: false,
            secrets: Some(secrets.clone()),
            connectors: Some(vec![Arc::new(skutrix_books_server::connectors::stripe::StripeApi::new(stripe))]),
            vendor_feeds: None,
            tax_providers: None,
            mail: None,
            smtp: None,
            clis: None,
            shell: None,
            releases: None,
        };
        World { dir, running: start(config).await.unwrap(), fake, secrets, client: Client::new() }
    }

    async fn api(&self, token: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("http://{}/api{path}", self.running.addr);
        let mut request = self.client.request(method.parse().unwrap(), url).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn pdf_text(&self, path: &str) -> String {
        let response = self.client.get(format!("http://{}/api{path}", self.running.addr)).bearer_auth(&self.running.ui_token).send().await.unwrap();
        let bytes = response.bytes().await.unwrap();
        extract_text("application/pdf", &bytes).unwrap_or_default()
    }

    async fn token(&self, role: &str) -> String {
        let (_, issued) = self.api(&self.running.ui_token, "POST", "/tokens", Some(json!({ "role": role, "label": role }))).await;
        issued["token"].as_str().unwrap().to_string()
    }

    /// Calls an MCP tool; returns whether it failed and what it said.
    async fn call(&self, token: &str, name: &str, arguments: Value) -> (bool, Value) {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        let response = self
            .client
            .post(format!("http://{}/mcp", self.running.addr))
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .unwrap();
        let reply: Value = response.json().await.unwrap();
        if reply.get("error").is_some() {
            return (true, reply["error"].clone());
        }
        let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_default();
        (reply["result"]["isError"] == true, serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
    }
}

#[tokio::test]
async fn a_connected_stripe_account_syncs_and_the_key_stays_in_the_secret_store() {
    let w = World::new().await;
    let ui = w.running.ui_token.clone();
    let (_, company) = w.api(&ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await;
    let company = company["id"].as_i64().unwrap();
    let (_, accounts) = w.api(&ui, "GET", &format!("/companies/{company}/accounts"), None).await;
    let account = |code: &str| accounts.as_array().unwrap().iter().find(|a| a["code"] == code).unwrap()["id"].as_i64().unwrap();
    let bank_accounts = format!("/companies/{company}/bank-accounts");
    let (_, stripe) = w.api(&ui, "POST", &bank_accounts, Some(json!({ "name": "Stripe balance", "ledger_account_id": account("1200"), "feed": "stripe" }))).await;
    let (_, checking) = w.api(&ui, "POST", &bank_accounts, Some(json!({ "name": "Checking", "ledger_account_id": account("1000") }))).await;
    let base = format!("{bank_accounts}/{}/connection", stripe["id"]);
    let maker = w.token("maker").await;
    let reviewer = w.token("reviewer").await;

    w.fake.lock().unwrap().transactions = vec![
        transaction("txn_1", "charge", 2000, 88, 1767636120, "Subscription creation"),
        transaction("txn_2", "charge", 1000, 59, 1767722520, "Subscription update"),
        transaction("txn_3", "payout", -1912, 0, 1767841800, "STRIPE PAYOUT"),
    ];

    // Only the owner connects, only a Stripe account, and only with a key that Stripe accepts.
    let good = json!({ "credentials": { "api_key": KEY } });
    assert_eq!(w.api(&maker, "POST", &format!("{base}/connect"), Some(good.clone())).await.0, StatusCode::FORBIDDEN);
    let (status, _) = w.api(&ui, "POST", &format!("{bank_accounts}/{}/connection/connect", checking["id"]), Some(good.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for bad in ["pk_test_an_invented_key_UvWx", "rk_test_an_invented_key_WRONG", "not a key"] {
        let (status, reply) = w.api(&ui, "POST", &format!("{base}/connect"), Some(json!({ "credentials": { "api_key": bad } }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert!(!reply.to_string().contains(bad), "an error must not repeat the key: {reply}");
    }
    assert!(w.secrets.is_empty());
    assert_eq!(w.api(&ui, "GET", &base, None).await.1, Value::Null);
    let (is_error, message) = w.call(&maker, "sync_account", json!({ "bank_account_id": stripe["id"] })).await;
    assert!(is_error && message.to_string().contains("not connected"), "{message}");

    // Connecting keeps the key in the secret store and nowhere else.
    let (status, connection) = w.api(&ui, "POST", &format!("{base}/connect"), Some(good)).await;
    assert_eq!(status, StatusCode::OK, "{connection}");
    assert_eq!((&connection["credential_hint"], &connection["credential_warning"], &connection["auto_sync"]), (&json!("restricted key ending UvWx"), &Value::Null, &json!(true)));
    assert!(!connection.to_string().contains(KEY) && connection.get("secret_ref").is_none(), "{connection}");
    assert_eq!(w.secrets.len(), 1);
    let (_, accounts) = w.api(&ui, "GET", &bank_accounts, None).await;
    let connected: Vec<bool> = accounts.as_array().unwrap().iter().map(|a| a["connected"].as_bool().unwrap()).collect();
    assert_eq!(connected.iter().filter(|c| **c).count(), 1, "{accounts}");
    // A key saved before credentials had named fields was stored bare; it still works.
    {
        use skutrix_books_server::secrets::SecretStore;
        let name = w.secrets.names().remove(0);
        assert!(name.starts_with("stripe-") && w.secrets.get(&name).unwrap().unwrap().contains("api_key"));
        w.secrets.set(&name, KEY).unwrap();
    }
    w.fake.lock().unwrap().queries.clear();

    // Sources describe themselves, so the UI needs no knowledge of any one service.
    let (_, sources) = w.api(&ui, "GET", "/sources", None).await;
    let source = |feed: &str| sources.as_array().unwrap().iter().find(|s| s["feed"] == feed).unwrap().clone();
    assert_eq!(source("bank")["api"], Value::Null);
    assert_eq!((&source("stripe")["api"]["service"], &source("stripe")["api"]["fields"][0]["name"]), (&json!("Stripe"), &json!("api_key")));
    let (status, reply) = w.api(&ui, "POST", &format!("{base}/connect"), Some(json!({ "credentials": { "token": KEY } }))).await;
    assert!(status == StatusCode::BAD_REQUEST && reply.to_string().contains("Restricted API key is required"), "{reply}");

    // A maker agent syncs without ever holding the key. Three transactions arrive over two pages as five lines.
    let (is_error, summary) = w.call(&maker, "sync_account", json!({ "bank_account_id": stripe["id"] })).await;
    assert!(!is_error, "{summary}");
    assert!(!summary.to_string().contains("rk_test"), "{summary}");
    assert_eq!((&summary["new_transactions"], &summary["uncategorized"]), (&json!(5), &json!(5)));
    assert_eq!((&summary["remote_balance_cents"], &summary["expected_balance_cents"], &summary["difference_cents"]), (&json!(941), &json!(941), &json!(0)));
    {
        let fake = w.fake.lock().unwrap();
        assert_eq!(fake.queries.len(), 2, "two pages");
        assert!(!fake.queries[0].contains_key("created[gte]") && !fake.queries[0].contains_key("starting_after"), "the first sync reads everything");
        assert_eq!(fake.queries[1].get("starting_after").map(String::as_str), Some("txn_2"));
    }
    let (_, lines) = w.api(&ui, "GET", &format!("/companies/{company}/bank-transactions?bank_account_id={}", stripe["id"]), None).await;
    let mut seen: Vec<(String, i64)> = lines.as_array().unwrap().iter().map(|t| (t["description"].as_str().unwrap().to_string(), t["amount_cents"].as_i64().unwrap())).collect();
    seen.sort();
    assert_eq!(seen[0], ("Charge: Subscription creation".to_string(), 2000));
    assert_eq!(seen.iter().map(|l| l.1).sum::<i64>(), 941);

    // The next sync asks only for what is recent, and what it has already seen adds nothing.
    w.fake.lock().unwrap().queries.clear();
    w.fake.lock().unwrap().transactions.push(transaction("txn_4", "refund", -500, 0, 1768014600, "Refund"));
    w.fake.lock().unwrap().pending_cents = 300;
    let (status, summary) = w.api(&ui, "POST", &format!("{base}/sync"), None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!((&summary["new_transactions"], &summary["duplicates_skipped"], &summary["remote_balance_cents"], &summary["difference_cents"]), (&json!(1), &json!(5), &json!(441), &json!(0)));
    assert_eq!(w.fake.lock().unwrap().queries[0].get("created[gte]").map(String::as_str), Some("1767582600"), "three days before the newest seen");
    let (_, again) = w.api(&ui, "POST", &format!("{base}/sync"), None).await;
    assert_eq!((&again["new_transactions"], &again["batch_id"]), (&json!(0), &json!(0)));

    // The same period from a file adds nothing either.
    let csv = "id,Type,Amount,Fee,Net,Currency,Created (UTC),Description\ntxn_1,charge,20.00,0.88,19.12,usd,2026-01-05 18:02,Subscription creation\n";
    let (_, from_file) = w.call(&maker, "import_bank_csv", json!({ "bank_account_id": stripe["id"], "filename": "s.csv", "csv_text": csv })).await;
    assert_eq!((&from_file["new_transactions"], &from_file["duplicates_skipped"]), (&json!(0), &json!(2)), "{from_file}");

    // Booking one sale makes no difference to the comparison: it counted the unbooked line already.
    let charge = lines.as_array().unwrap().iter().find(|t| t["amount_cents"] == 2000).unwrap()["id"].as_i64().unwrap();
    let body = json!({ "kind": "categorization", "bank_transaction_id": charge, "account_id": account("4000"), "rationale": "Stripe sale" });
    let (_, proposal) = w.api(&ui, "POST", &format!("/companies/{company}/proposals"), Some(body)).await;
    w.api(&ui, "POST", &format!("/proposals/{}/approve", proposal["id"]), None).await;
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.1["difference_cents"], 0);

    // The status shows the outcome, and reviewers have no sync tool.
    let (_, status) = w.api(&reviewer, "GET", &base, None).await;
    assert!(status["last_success_at"].is_string() && status["last_error"].is_null(), "{status}");
    assert_eq!((&status["remote_balance_cents"], &status["expected_balance_cents"]), (&json!(441), &json!(441)));
    assert!(w.call(&reviewer, "sync_account", json!({ "bank_account_id": stripe["id"] })).await.1.to_string().contains("unknown tool"));
    let (_, off) = w.api(&ui, "POST", &format!("{base}/auto-sync"), Some(json!({ "on": false }))).await;
    assert_eq!(off["auto_sync"], false);
    assert_eq!(w.api(&maker, "POST", &format!("{base}/auto-sync"), Some(json!({ "on": true }))).await.0, StatusCode::FORBIDDEN);

    // A key that Stripe stops accepting is reported and recorded, without the key.
    w.fake.lock().unwrap().key = "rk_test_an_invented_key_rotated".into();
    let (status, failure) = w.api(&ui, "POST", &format!("{base}/sync"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(failure.to_string().contains("did not accept the key") && !failure.to_string().contains("rk_test"), "{failure}");
    let (_, status) = w.api(&ui, "GET", &base, None).await;
    assert!(status["last_error"].as_str().unwrap().contains("did not accept"), "{status}");

    // The key was never written to the database.
    w.running.stop().await;
    for entry in std::fs::read_dir(w.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(!bytes.windows(KEY.len()).any(|window| window == KEY.as_bytes()), "the key is in {}", path.display());
        }
    }
}

#[tokio::test]
async fn a_sync_tells_withheld_tax_from_the_fee_and_corrects_what_an_earlier_one_booked() {
    let w = World::new().await;
    let ui = w.running.ui_token.clone();
    let (_, company) = w.api(&ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await;
    let company = company["id"].as_i64().unwrap();
    let (_, listed) = w.api(&ui, "GET", &format!("/companies/{company}/platforms"), None).await;
    let offer = listed["offers"].as_array().unwrap().iter().find(|o| o["feed"] == "stripe").unwrap().clone();
    let mut setup = json!({ "accounts": {} });
    for account in offer["accounts"].as_array().unwrap().iter().filter(|a| !a["suggested"].is_null()) {
        match account["role"].as_str().unwrap() {
            "clearing" => setup["clearing"] = account["suggested"].clone(),
            role => setup["accounts"][role] = account["suggested"].clone(),
        }
    }
    setup["feed"] = json!("stripe");
    let (status, stripe) = w.api(&ui, "POST", &format!("/companies/{company}/platforms"), Some(setup)).await;
    assert_eq!(status, StatusCode::OK, "{stripe}");
    let base = format!("/companies/{company}/bank-accounts/{}/connection", stripe["bank_account_id"]);
    // As an earlier version read it: nothing says that part of the fee is tax.
    w.fake.lock().unwrap().transactions = vec![transaction("txn_1", "charge", 1000, 150, 1767636120, "")];
    assert_eq!(w.api(&ui, "POST", &format!("{base}/connect"), Some(json!({ "credentials": { "api_key": KEY } }))).await.0, StatusCode::OK);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.1["auto_posted"], 2);

    let details = |fee: i64, tax: i64| json!([{ "amount": fee, "currency": "usd", "type": "stripe_fee" }, { "amount": tax, "currency": "usd", "type": "withheld_tax" }]);
    {
        let mut fake = w.fake.lock().unwrap();
        fake.transactions[0]["fee_details"] = details(50, 100);
        let mut later = transaction("txn_2", "charge", 1000, 150, 1767722520, "");
        later["fee_details"] = details(50, 100);
        fake.transactions.push(later);
    }
    let (_, summary) = w.api(&ui, "POST", &format!("{base}/sync"), None).await;
    assert_eq!((&summary["new_transactions"], &summary["auto_posted"], &summary["difference_cents"]), (&json!(3), &json!(3), &json!(0)), "{summary}");
    let (_, asked) = w.api(&ui, "GET", &format!("/companies/{company}/proposals?status=escalated"), None).await;
    assert_eq!(asked.as_array().unwrap().len(), 1, "{asked}");
    let (status, _) = w.api(&ui, "POST", &format!("/proposals/{}/approve", asked[0]["id"]), None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, listed) = w.api(&ui, "GET", &format!("/companies/{company}/platforms"), None).await;
    let platform = &listed["platforms"][0];
    assert_eq!((&platform["totals"]["fee"], &platform["totals"]["withheld_tax"], &platform["clearing_cents"]), (&json!(-100), &json!(-200), &json!(1700)));
}

#[tokio::test]
async fn sales_tax_is_found_behind_each_charge_and_refund_and_earlier_sales_are_put_to_the_owner() {
    let w = World::new().await;
    let ui = w.running.ui_token.clone();
    let (_, company) = w.api(&ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await;
    let company = company["id"].as_i64().unwrap();
    let platforms = format!("/companies/{company}/platforms");
    let (_, listed) = w.api(&ui, "GET", &platforms, None).await;
    let offer = listed["offers"].as_array().unwrap().iter().find(|o| o["feed"] == "stripe").unwrap().clone();
    let offered = |role: &str, what: &str| offer["accounts"].as_array().unwrap().iter().find(|a| a["role"] == role).unwrap()[what].clone();
    let mut setup = json!({ "feed": "stripe", "clearing": offered("clearing", "suggested"), "accounts": { "sales": offered("sales", "suggested"), "fees": offered("fees", "suggested") } });
    let (status, stripe) = w.api(&ui, "POST", &platforms, Some(setup.clone())).await;
    assert_eq!(status, StatusCode::OK, "{stripe}");
    let base = format!("/companies/{company}/bank-accounts/{}/connection", stripe["bank_account_id"]);

    let from = |id: &str, kind: &str, amount: i64, fee: i64, created: i64, source: &str| {
        let mut t = transaction(id, kind, amount, fee, created, "");
        t["source"] = json!(source);
        t
    };
    let mut managed = from("txn_3", "charge", 1080, 130, 1767722520, "ch_managed");
    managed["fee_details"] = json!([{ "amount": 50, "type": "stripe_fee" }, { "amount": 80, "type": "withheld_tax" }]);
    {
        let mut fake = w.fake.lock().unwrap();
        fake.forbidden = ["/v1/charges", "/v1/invoice_payments", "/v1/checkout", "/v1/credit_notes", "/v1/refunds"].map(String::from).to_vec();
        fake.objects = [
            ("/v1/charges/ch_invoice", json!({ "id": "ch_invoice", "amount": 10800, "payment_intent": "pi_invoice" })),
            ("/v1/charges/ch_checkout", json!({ "id": "ch_checkout", "amount": 2160, "payment_intent": "pi_checkout" })),
            ("/v1/charges/ch_plain", json!({ "id": "ch_plain", "amount": 700, "payment_intent": "pi_plain" })),
            ("/v1/invoice_payments?pi_invoice", json!([{ "id": "inpay_1", "amount_paid": 10800, "amount_requested": 10800, "invoice": { "id": "in_1", "total": 10800, "total_taxes": [{ "amount": 800 }] } }])),
            ("/v1/checkout/sessions?pi_checkout", json!([{ "id": "cs_1", "amount_total": 2160, "total_details": { "amount_tax": 160 } }])),
            ("/v1/refunds/re_1", json!({ "id": "re_1", "amount": 5400, "created": 1767809000, "charge": "ch_invoice", "status": "succeeded" })),
            ("/v1/refunds?ch_invoice", json!([{ "id": "re_1", "amount": 5400, "created": 1767809000, "charge": "ch_invoice", "status": "succeeded" }])),
        ]
        .map(|(path, answer)| (path.to_string(), answer))
        .into();
        fake.transactions = vec![from("txn_1", "charge", 10800, 0, 1767636120, "ch_invoice"), managed];
    }

    // With no account for the tax, a key for the balance is enough, and the tax is in sales.
    let key = json!({ "credentials": { "api_key": KEY } });
    assert_eq!(w.api(&ui, "POST", &format!("{base}/connect"), Some(key.clone())).await.0, StatusCode::OK);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.1["auto_posted"], 4);

    // Choosing the account calls for more access. Until the key has it nothing is imported with the tax in it.
    setup["accounts"]["taxes"] = json!({ "new_account": offered("taxes", "new_account") });
    let (status, _) = w.api(&ui, "POST", &format!("{platforms}/{}", stripe["bank_account_id"]), Some(setup)).await;
    assert_eq!(status, StatusCode::OK);
    w.fake.lock().unwrap().transactions.extend([
        from("txn_4", "charge", 2160, 0, 1767722530, "ch_checkout"),
        from("txn_5", "charge", 700, 0, 1767722540, "ch_plain"),
        from("txn_6", "refund", -5400, 0, 1767809000, "re_1"),
    ]);
    for path in ["sync", "connect"] {
        let (status, refused) = w.api(&ui, "POST", &format!("{base}/{path}"), Some(key.clone())).await;
        assert!(status == StatusCode::BAD_REQUEST && refused.to_string().contains("invoice_read"), "{path}: {refused}");
    }
    w.fake.lock().unwrap().forbidden.clear();
    let (_, summary) = w.api(&ui, "POST", &format!("{base}/sync"), None).await;
    assert_eq!((&summary["new_transactions"], &summary["auto_posted"], &summary["difference_cents"]), (&json!(3), &json!(3), &json!(0)), "{summary}");

    // The new lines are booked apart. The sale already booked waits for the owner; the tax Stripe withheld is not touched.
    let platform = || async { w.api(&ui, "GET", &platforms, None).await.1["platforms"][0].clone() };
    let owed = |rows: &Value| rows.as_array().unwrap().iter().find(|r| r["name"] == "Sales tax payable").unwrap()["balance_cents"].clone();
    let trial = format!("/companies/{company}/trial-balance");
    let (_, rows) = w.api(&ui, "GET", &trial, None).await;
    assert_eq!(owed(&rows), json!(-160 + 400), "{rows}");
    let (_, asked) = w.api(&ui, "GET", &format!("/companies/{company}/proposals?status=escalated"), None).await;
    assert_eq!(asked.as_array().unwrap().len(), 1, "{asked}");
    assert!(asked[0]["rationale"].as_str().unwrap().contains("$8.00"), "{asked}");
    assert_eq!(w.api(&ui, "POST", &format!("/proposals/{}/approve", asked[0]["id"]), None).await.0, StatusCode::OK);
    assert_eq!(owed(&w.api(&ui, "GET", &trial, None).await.1), json!(-800 - 160 + 400));
    let totals = platform().await["totals"].clone();
    assert_eq!((&totals["sale"], &totals["refund"], &totals["tax"], &totals["withheld_tax"]), (&json!(10000 + 1080 + 2000 + 700), &json!(-5000), &json!(560), &json!(-80)));
}

#[tokio::test]
async fn disconnecting_removes_the_key() {
    let w = World::new().await;
    let ui = w.running.ui_token.clone();
    let (_, company) = w.api(&ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" }))).await;
    let company = company["id"].as_i64().unwrap();
    let (_, accounts) = w.api(&ui, "GET", &format!("/companies/{company}/accounts"), None).await;
    let clearing = accounts.as_array().unwrap().iter().find(|a| a["code"] == "1200").unwrap()["id"].as_i64().unwrap();
    let body = json!({ "name": "Stripe balance", "ledger_account_id": clearing, "feed": "stripe" });
    let (_, stripe) = w.api(&ui, "POST", &format!("/companies/{company}/bank-accounts"), Some(body)).await;
    let base = format!("/companies/{company}/bank-accounts/{}/connection", stripe["id"]);
    w.fake.lock().unwrap().transactions = vec![transaction("txn_1", "charge", 2000, 88, 1767636120, "Sale")];

    assert_eq!(w.api(&ui, "POST", &format!("{base}/connect"), Some(json!({ "credentials": { "api_key": KEY } }))).await.0, StatusCode::OK);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.1["new_transactions"], 2);

    // Replacing the key overwrites the old one rather than leaving it behind.
    let replacement = "rk_test_another_made_up_key_HgFe";
    w.fake.lock().unwrap().key = replacement.into();
    let (status, connection) = w.api(&ui, "POST", &format!("{base}/connect"), Some(json!({ "credentials": { "api_key": replacement } }))).await;
    assert_eq!((status, &connection["credential_hint"]), (StatusCode::OK, &json!("restricted key ending HgFe")));
    assert_eq!(w.secrets.len(), 1);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.0, StatusCode::OK);

    let maker = w.token("maker").await;
    assert_eq!(w.api(&maker, "POST", &format!("{base}/disconnect"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/disconnect"), None).await.0, StatusCode::OK);
    assert!(w.secrets.is_empty());
    assert_eq!(w.api(&ui, "GET", &base, None).await.1, Value::Null);
    assert_eq!(w.api(&ui, "POST", &format!("{base}/sync"), None).await.0, StatusCode::CONFLICT);
    // The lines that were imported stay.
    let (_, lines) = w.api(&ui, "GET", &format!("/companies/{company}/bank-transactions?bank_account_id={}", stripe["id"]), None).await;
    assert_eq!(lines.as_array().unwrap().len(), 2);
    let _: &dyn SecretStore = w.secrets.as_ref();
}

#[tokio::test]
async fn an_invoice_is_paid_through_a_link_once_the_owner_turned_links_on() {
    let world = World::new().await;
    let ui = world.running.ui_token.clone();
    let maker = world.token("maker").await;
    let (_, company) = world.api(&ui, "POST", "/companies", Some(json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "accrual" }))).await;
    let base = format!("/companies/{}", company["id"]);
    let post = async |path: String, body: Value| world.api(&ui, "POST", &format!("{base}{path}"), Some(body)).await;

    let (_, setup) = world.api(&ui, "GET", &format!("{base}/pay-links"), None).await;
    assert_eq!((&setup["connection"], &setup["accounts"], &setup["services"]), (&Value::Null, &json!([]), &json!(["Stripe"])));
    let (_, platforms) = world.api(&ui, "GET", &format!("{base}/platforms"), None).await;
    let offer = platforms["offers"].as_array().unwrap().iter().find(|o| o["feed"] == "stripe").unwrap().clone();
    let mut chosen = serde_json::Map::new();
    for account in offer["accounts"].as_array().unwrap().iter().filter(|a| a["suggested"].is_object()) {
        chosen.insert(account["role"].as_str().unwrap().into(), account["suggested"].clone());
    }
    let (status, stripe) = post("/platforms".into(), json!({ "feed": "stripe", "clearing": chosen.remove("clearing"), "accounts": chosen, "options": {} })).await;
    assert_eq!(status, StatusCode::OK, "{stripe}");
    let account = &stripe["bank_account_id"];

    let (_, customer) = post("/customers".into(), json!({ "name": "Globex LLC" })).await;
    let draft = async |cents: i64| {
        let draft = json!({ "customer_id": customer["id"], "issue_date": "2026-01-02", "lines": [{ "description": "Consulting", "quantity": 1000, "unit_price_cents": cents }] });
        let (status, page) = post("/invoices".into(), draft).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page["id"].clone()
    };

    // Off until the owner turns it on, with a key that can do nothing else.
    let first = draft(50_000).await;
    let (_, issued) = post(format!("/invoices/{first}/issue"), json!({ "pay_link": true })).await;
    assert!(issued["state"] == "unpaid" && issued["pay_link_problem"].as_str().unwrap().contains("not turned on"), "{issued}");
    let on = |key: &str| json!({ "bank_account_id": account, "credentials": { "api_key": key } });
    assert!(post("/pay-links".into(), on("sk_test_an_invented_key_for_all")).await.1["error"].as_str().unwrap().contains("can move money"));
    assert_ne!(post("/pay-links".into(), on("rk_test_an_invented_key_refused")).await.0, StatusCode::OK);
    assert_eq!(world.api(&maker, "POST", &format!("{base}/pay-links"), Some(on(LINKS_KEY))).await.0, StatusCode::FORBIDDEN);
    let (status, setup) = post("/pay-links".into(), on(LINKS_KEY)).await;
    assert_eq!((status, &setup["connection"]["bank_account_id"]), (StatusCode::OK, account), "{setup}");
    assert!(!setup.to_string().contains(LINKS_KEY));

    // Its PDF was kept without a link. A link that is made later is on the PDF from then on, and in the email.
    let pdf = format!("{base}/invoices/{first}/pdf");
    assert!(!world.pdf_text(&pdf).await.contains("Pay online"));
    let (status, page) = post(format!("/invoices/{first}/pay-link"), json!({})).await;
    let text = world.pdf_text(&pdf).await;
    assert!(text.contains("Pay online with Stripe") && text.contains("https://pay.example.com/1"), "{text}");
    let (_, letter) = world.api(&ui, "GET", &format!("{base}/invoices/{first}/email"), None).await;
    assert!(letter["body"].as_str().unwrap().contains("pay online with Stripe, by card:\nhttps://pay.example.com/1"), "{letter}");
    assert_eq!((status, &page["pay_link"]["url"], &page["pay_link"]["service"]), (StatusCode::OK, &json!("https://pay.example.com/1"), &json!("Stripe")), "{page}");
    assert_eq!(world.api(&maker, "POST", &format!("{base}/invoices/{first}/pay-link"), Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    let asked = world.fake.lock().unwrap().links[0].clone();
    let number = page["number"].as_str().unwrap();
    assert_eq!(asked["payment_intent_data[description]"], format!("Invoice {number} from Acme Inc"));
    assert_eq!((asked["line_items[0][price_data][unit_amount]"].as_str(), asked["restrictions[completed_sessions][limit]"].as_str()), ("50000", "1"));
    assert!(asked.values().all(|v| !v.contains("Globex")), "the customer's name is not sent");

    // The payment arrives with the next sync, and pays the invoice.
    world.fake.lock().unwrap().transactions = vec![transaction("txn_1", "charge", 50_000, 1_480, 1_767_636_120, &format!("Invoice {number} from Acme Inc"))];
    assert_eq!(post(format!("/bank-accounts/{account}/connection/connect"), json!({ "credentials": { "api_key": KEY } })).await.0, StatusCode::OK);
    let (status, synced) = post(format!("/bank-accounts/{account}/connection/sync"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    let (_, paid) = world.api(&ui, "GET", &format!("{base}/invoices/{first}"), None).await;
    assert_eq!((&paid["owed_cents"], &paid["pay_link"]), (&json!(0), &Value::Null), "{paid}");

    // Stripe's refusal does not stop the invoice, and says why.
    let small = draft(100).await;
    let (_, issued) = post(format!("/invoices/{small}/issue"), json!({ "pay_link": true })).await;
    assert!(issued["number"].is_string() && issued["pay_link_problem"].as_str().unwrap().contains("too small"), "{issued}");

    // A void invoice's link is closed, and so are the others when links are turned off.
    let (void, last) = (draft(20_000).await, draft(30_000).await);
    for id in [&void, &last] {
        assert!(post(format!("/invoices/{id}/issue"), json!({ "pay_link": true })).await.1["pay_link"]["url"].is_string());
    }
    assert_eq!(post(format!("/invoices/{void}/void"), json!({ "reason": "Sent twice" })).await.0, StatusCode::OK);
    for _ in 0..100 {
        if world.fake.lock().unwrap().closed.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(world.fake.lock().unwrap().closed, ["plink_1", "plink_2"]);
    let kept = world.secrets.len();
    assert_eq!(post("/pay-links/off".into(), json!({})).await.1, json!({ "left_open": [] }));
    assert_eq!(world.fake.lock().unwrap().closed.last().unwrap(), "plink_3");
    assert_eq!(world.secrets.len(), kept - 1);
}
