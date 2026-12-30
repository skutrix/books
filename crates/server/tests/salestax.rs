//! Looking up sales tax against stand-ins for the states' files and services. Nothing here leaves the computer.

use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use skutrix_books_server::salestax::{california::California, statefiles::StateFiles, washington::Washington};
use skutrix_books_server::{start, Config, Running};
use axum::extract::{Path as Of, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Local, Months, NaiveDate};
use reqwest::Client;
use serde_json::{json, Value};

/// What the stand-ins were asked, in order.
type Asked = Arc<Mutex<Vec<String>>>;

const RATES: &str = "49,45,49,0.05,0.05,0.03,0.03,20040101,29991231\n49,00,003,0.0125,0.0125,0,0,20040101,29991231\n";
const BOUNDARIES: &str = "Z,20040101,29991231,,,,,,,,,,,,,,,84075,,84075,,,49,49,003,,,,\n";

fn zipped(name: &str, text: &str) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
    archive.write_all(text.as_bytes()).unwrap();
    archive.finish().unwrap().into_inner()
}

async fn list(State(asked): State<Asked>, Of(folder): Of<String>) -> Html<&'static str> {
    asked.lock().unwrap().push(format!("list {folder}"));
    Html(if folder == "Rates" { "<a href=\"/Rates/UTR2026Q1DEC1.csv\">UTR2026Q1DEC1.csv</a>" } else { "<a href=\"/Boundary/UTB2026Q1DEC1.zip\">UTB2026Q1DEC1.zip</a>" })
}

async fn file(State(asked): State<Asked>, Of((_, name)): Of<(String, String)>) -> Response {
    asked.lock().unwrap().push(format!("file {name}"));
    match name.as_str() {
        "UTR2026Q1DEC1.csv" => RATES.into_response(),
        "UTB2026Q1DEC1.zip" => zipped("UTB.csv", BOUNDARIES).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn california(State(asked): State<Asked>, RawQuery(query): RawQuery) -> Json<Value> {
    asked.lock().unwrap().push(query.unwrap());
    Json(json!({ "taxRateInfo": [{ "rate": 0.0875, "jurisdiction": "SPRINGFIELD", "city": "SPRINGFIELD", "county": "EXAMPLE", "tac": "000000000000" }], "geocodeInfo": { "confidence": "High" } }))
}

async fn washington(State(asked): State<Asked>, RawQuery(query): RawQuery) -> &'static str {
    asked.lock().unwrap().push(query.unwrap());
    "LocationCode=1234 Rate=0.084 ResultCode=0"
}

async fn stand_ins(asked: Asked) -> String {
    let app = Router::new()
        .route("/files/{folder}/", get(list))
        .route("/files/{folder}/{name}", get(file))
        .route("/api/taxrate/GetRateByAddress", get(california))
        .route("/webapi/AddressRates.aspx", get(washington))
        .with_state(asked);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

struct Books {
    dir: tempfile::TempDir,
    running: Running,
    client: Client,
    asked: Asked,
}

impl Books {
    /// Books of a company in California.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let asked = Asked::default();
        let base = stand_ins(asked.clone()).await;
        let config = Config {
            data_dir: dir.path().to_path_buf(),
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            web_dir: None,
            run_harness: false,
            secrets: None,
            connectors: None,
            vendor_feeds: None,
            tax_providers: Some(vec![Arc::new(StateFiles::new(format!("{base}/files"), dir.path().join("sales-tax"))), Arc::new(California::new(&base)), Arc::new(Washington::new(&base))]),
            mail: None,
            smtp: None,
            clis: None,
            shell: None,
            releases: None,
        };
        let books = Books { running: start(config).await.unwrap(), dir, client: Client::new(), asked };
        let (status, company) = books.post("/companies", json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" })).await;
        assert_eq!(status, StatusCode::OK, "{company}");
        let (_, setup) = books.get("/companies/1/invoice-setup").await;
        let mut settings = setup["settings"].clone();
        settings["address"] = json!("1 Example Rd\nShelbyville, CA 90002");
        assert_eq!(books.post("/companies/1/invoice-setup", settings).await.0, StatusCode::OK);
        books
    }

    async fn send(&self, token: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = self.client.request(method.parse().unwrap(), format!("http://{}/api{path}", self.running.addr)).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        (response.status(), response.json().await.unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(&self.running.ui_token, "POST", path, Some(body)).await
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(&self.running.ui_token, "GET", path, None).await
    }

    async fn customer(&self, name: &str, address: &str) -> i64 {
        let (status, customer) = self.post("/companies/1/customers", json!({ "name": name, "address": address })).await;
        assert_eq!(status, StatusCode::OK, "{customer}");
        customer["id"].as_i64().unwrap()
    }

    async fn choose(&self, state: &str, provider: Option<&str>) -> StatusCode {
        self.post(&format!("/companies/1/sales-tax/states/{state}"), json!({ "provider": provider })).await.0
    }

    async fn look_up(&self, customer: i64, day: NaiveDate) -> (StatusCode, Value) {
        self.post("/companies/1/sales-tax/look-up", json!({ "customer_id": customer, "day": day })).await
    }

    async fn offer(&self, customer: i64) -> Value {
        self.get(&format!("/companies/1/sales-tax/customers/{customer}?day={}", today())).await.1
    }

    /// Calls a tool of the assistants and reads its answer.
    async fn call(&self, token: &str, tool: &str, arguments: Value) -> Value {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
        let request = self.client.post(format!("http://{}/mcp", self.running.addr)).bearer_auth(token).header("Accept", "application/json, text/event-stream").header("MCP-Protocol-Version", "2025-06-18");
        let answer = request.json(&call).send().await.unwrap().text().await.unwrap();
        let answer: Value = serde_json::from_str(answer.lines().find_map(|l| l.strip_prefix("data:")).unwrap_or(&answer)).unwrap();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap_or_else(|_| json!(text))
    }

    fn take_asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

#[tokio::test]
async fn no_one_is_asked_until_the_owner_chooses_a_source() {
    let b = Books::new().await;
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, CA 90001").await;
    assert_eq!(b.offer(customer).await["state"], Value::Null);
    let (status, refused) = b.look_up(customer, today()).await;
    assert!(status == StatusCode::BAD_REQUEST && refused["error"].as_str().unwrap().contains("no state is chosen"), "{refused}");
    assert!(b.take_asked().is_empty());

    let agent = b.post("/tokens", json!({ "role": "maker", "label": "m" })).await.1["token"].as_str().unwrap().to_string();
    let body = || Some(json!({ "provider": "california" }));
    assert_eq!(b.send(&agent, "POST", "/companies/1/sales-tax/states/CA", body()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.choose("TX", Some("california")).await, StatusCode::BAD_REQUEST);
    assert_eq!(b.choose("CA", Some("nobody")).await, StatusCode::BAD_REQUEST);
    assert_eq!(b.choose("CA", Some("california")).await, StatusCode::OK);
    // Saying that it can be looked up asks no one either.
    let offer = b.offer(customer).await;
    assert_eq!((&offer["state"]["name"], &offer["taxed"]["goods"], &offer["taxed"]["services"]), (&json!("California"), &json!(true), &Value::Null), "{offer}");
    assert!(b.take_asked().is_empty());

    assert_eq!(b.look_up(customer, today()).await.0, StatusCode::OK);
    // The street, the city and the ZIP code, and not whose they are.
    assert_eq!(b.take_asked(), ["address=7+Example+St&city=Springfield&zip=90001"]);
    assert_eq!(b.choose("CA", None).await, StatusCode::OK);
    assert_eq!(b.look_up(customer, today()).await.0, StatusCode::BAD_REQUEST);
    assert!(b.take_asked().is_empty());
}

#[tokio::test]
async fn an_address_is_sent_once_and_again_only_when_it_changes() {
    let b = Books::new().await;
    b.choose("CA", Some("california")).await;
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, CA 90001").await;
    let (_, found) = b.look_up(customer, today()).await;
    assert_eq!((&found["place"], &found["rate_ppm"]), (&json!("Springfield, CA"), &json!(87_500)), "{found}");
    assert!(found["notes"][0].as_str().unwrap().contains("city and county part"), "{found}");
    assert_eq!(b.look_up(customer, today()).await.1, found);
    assert_eq!(b.take_asked().len(), 1);
    let key = b.offer(customer).await["key"].clone();

    let changed = json!({ "name": "Globex LLC", "address": "9 Example St\nSpringfield, CA 90001" });
    assert_eq!(b.post(&format!("/companies/1/customers/{customer}"), changed).await.0, StatusCode::OK);
    assert_ne!(b.offer(customer).await["key"], key);
    b.look_up(customer, today()).await;
    assert_eq!(b.take_asked(), ["address=9+Example+St&city=Springfield&zip=90001"]);
}

#[tokio::test]
async fn an_assistants_draft_gets_its_tax_and_only_the_owner_says_what_is_taxed() {
    let b = Books::new().await;
    b.choose("CA", Some("california")).await;
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, CA 90001").await;
    let agent = b.post("/tokens", json!({ "role": "interactive", "label": "a" })).await.1["token"].as_str().unwrap().to_string();
    let goods = b.call(&agent, "save_product", json!({ "name": "Widget", "unit_price_cents": 10_000, "tax_category": "goods" })).await["id"].clone();
    let help = b.call(&agent, "save_product", json!({ "name": "Setup", "unit_price_cents": 10_000, "tax_category": "services" })).await["id"].clone();

    // Nothing that is sold is known to be taxed, so the address stays here.
    let lines = |ids: &[&Value]| json!({ "customer_id": customer, "invoice_lines": ids.iter().map(|id| json!({ "product_id": id, "quantity": 1000 })).collect::<Vec<_>>() });
    let draft = b.call(&agent, "draft_invoice", lines(&[&help])).await;
    assert!(draft["lines"][0]["tax_open"].as_str().unwrap().contains("taxed in California"), "{draft}");
    assert!(b.take_asked().is_empty());
    let answer = json!({ "category": "services", "taxed": false });
    assert_eq!(b.send(&agent, "POST", "/companies/1/sales-tax/states/CA/taxed", Some(answer.clone())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/companies/1/sales-tax/states/CA/taxed", answer).await.0, StatusCode::OK);
    assert_eq!(b.post("/companies/1/sales-tax/states/CA/taxed", json!({ "category": "gold", "taxed": true })).await.0, StatusCode::BAD_REQUEST);

    let draft = b.call(&agent, "draft_invoice", lines(&[&goods, &help])).await;
    assert_eq!((&draft["tax_cents"], &draft["lines"][1]["tax_open"], &draft["sales_tax_problem"]), (&json!(875), &Value::Null, &Value::Null), "{draft}");
    assert_eq!(b.take_asked().len(), 1);
    assert_eq!(b.get("/companies/1/tax-rates").await.1, json!([]));
    let told = b.call(&agent, "look_up_sales_tax", json!({ "customer_id": customer })).await;
    assert_eq!((&told["rate_ppm"], &told["taxed"]["services"], &told["taxed"]["software"]), (&json!(87_500), &json!(false), &Value::Null), "{told}");

    // A rate that cannot be found leaves the line open and says why.
    let nowhere = b.customer("Initech LLC", "7 Example St\nSpringfield, UT 84999").await;
    b.choose("UT", Some("state-files")).await;
    let draft = b.call(&agent, "draft_invoice", json!({ "customer_id": nowhere, "invoice_lines": [{ "product_id": goods, "quantity": 1000 }] })).await;
    assert!(draft["lines"][0]["tax_open"].is_string() && draft["sales_tax_problem"].is_string(), "{draft}");
}

#[tokio::test]
async fn a_states_files_are_downloaded_once_and_read_here() {
    let b = Books::new().await;
    assert_eq!(b.choose("UT", Some("state-files")).await, StatusCode::OK);
    let sales_tax: &Path = &b.dir.path().join("sales-tax");
    std::fs::create_dir_all(sales_tax).unwrap();
    std::fs::write(sales_tax.join("UTR2025Q4SEP1.csv"), "old").unwrap();
    std::fs::write(sales_tax.join("notes.txt"), "the owner's own").unwrap();
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, UT 84075").await;
    let (status, found) = b.look_up(customer, today()).await;
    assert_eq!((status, &found["rate_ppm"], &found["matched"]), (StatusCode::OK, &json!(62_500), &json!("zip")), "{found}");
    assert_eq!(b.take_asked(), ["list Rates", "file UTR2026Q1DEC1.csv", "list Boundary", "file UTB2026Q1DEC1.zip"]);
    assert!(!sales_tax.join("UTR2025Q4SEP1.csv").exists() && sales_tax.join("notes.txt").exists());

    // An earlier day is answered from the same files.
    assert_eq!(b.look_up(customer, today() - Months::new(12)).await.0, StatusCode::OK);
    let elsewhere = b.customer("Initech LLC", "7 Example St\nSpringfield, UT 84999").await;
    assert_eq!(b.look_up(elsewhere, today()).await.0, StatusCode::BAD_REQUEST);
    assert!(b.take_asked().is_empty());
}

#[tokio::test]
async fn a_service_that_knows_only_today_is_not_asked_about_another_quarter() {
    let b = Books::new().await;
    b.choose("WA", Some("washington")).await;
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, WA 98501-1001").await;
    let (_, found) = b.look_up(customer, today()).await;
    assert_eq!((&found["rate_ppm"], found["notes"].as_array().unwrap().len()), (&json!(84_000), 0), "{found}");
    assert_eq!(b.take_asked(), ["output=text&addr=7+Example+St&city=Springfield&zip=98501-1001"]);
    let (status, refused) = b.look_up(customer, today() - Months::new(3)).await;
    assert!(status == StatusCode::BAD_REQUEST && refused["error"].as_str().unwrap().contains("current quarter"), "{refused}");
    assert!(b.take_asked().is_empty());
}

#[tokio::test]
async fn a_customer_who_pays_no_tax_or_has_no_plain_address_is_not_looked_up() {
    let b = Books::new().await;
    b.choose("CA", Some("california")).await;
    let vague = b.customer("Globex LLC", "Springfield").await;
    assert!(b.offer(vague).await["problem"].as_str().unwrap().starts_with("the address should end with"));
    assert_eq!(b.look_up(vague, today()).await.0, StatusCode::BAD_REQUEST);
    let (_, exempt) = b.post("/companies/1/customers", json!({ "name": "Initech LLC", "address": "7 Example St\nSpringfield, CA 90001", "tax_exempt": true })).await;
    assert!(b.look_up(exempt["id"].as_i64().unwrap(), today()).await.1["error"].as_str().unwrap().contains("pays no sales tax"));
    assert!(b.take_asked().is_empty());
}
