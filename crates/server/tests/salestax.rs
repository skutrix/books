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
    assert_eq!(b.get(&format!("/companies/1/sales-tax/customers/{customer}")).await.1, json!({ "source": null, "state": null, "problem": null }));
    let (status, refused) = b.look_up(customer, today()).await;
    assert!(status == StatusCode::BAD_REQUEST && refused["error"].as_str().unwrap().contains("no source is chosen"), "{refused}");
    assert!(b.take_asked().is_empty());

    let agent = b.post("/tokens", json!({ "role": "maker", "label": "m" })).await.1["token"].as_str().unwrap().to_string();
    let body = || Some(json!({ "provider": "california" }));
    assert_eq!(b.send(&agent, "POST", "/companies/1/sales-tax/states/CA", body()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.choose("TX", Some("california")).await, StatusCode::BAD_REQUEST);
    assert_eq!(b.choose("CA", Some("nobody")).await, StatusCode::BAD_REQUEST);
    assert_eq!(b.choose("CA", Some("california")).await, StatusCode::OK);
    // Saying that it can be looked up asks no one either.
    assert_eq!(b.get(&format!("/companies/1/sales-tax/customers/{customer}")).await.1["state"], "California");
    assert!(b.take_asked().is_empty());

    assert_eq!(b.look_up(customer, today()).await.0, StatusCode::OK);
    // The street, the city and the ZIP code, and not whose they are.
    assert_eq!(b.take_asked(), ["address=7+Example+St&city=Springfield&zip=90001"]);
    assert_eq!(b.choose("CA", None).await, StatusCode::OK);
    assert_eq!(b.look_up(customer, today()).await.0, StatusCode::BAD_REQUEST);
    assert!(b.take_asked().is_empty());
}

#[tokio::test]
async fn a_rate_that_was_looked_up_becomes_a_tax_rate_once() {
    let b = Books::new().await;
    b.choose("CA", Some("california")).await;
    let customer = b.customer("Globex LLC", "7 Example St\nSpringfield, CA 90001").await;
    let (_, found) = b.look_up(customer, today()).await;
    assert_eq!((&found["name"], &found["rate_ppm"], &found["tax_rate_id"]), (&json!("Springfield, CA sales tax"), &json!(87_500), &Value::Null), "{found}");
    assert!(found["notes"][0].as_str().unwrap().contains("city and county part"), "{found}");

    let used = json!({ "name": found["name"], "rate_ppm": 87_500 });
    let (status, rate) = b.post("/companies/1/sales-tax/use", used.clone()).await;
    assert_eq!(status, StatusCode::OK, "{rate}");
    assert_eq!(b.post("/companies/1/sales-tax/use", used.clone()).await.1["id"], rate["id"]);
    assert_eq!(b.look_up(customer, today()).await.1["tax_rate_id"], rate["id"]);
    // A new percentage is a new rate, because invoices use the old one.
    let (_, later) = b.post("/companies/1/sales-tax/use", json!({ "name": found["name"], "rate_ppm": 90_000 })).await;
    assert_eq!(later["name"], "Springfield, CA sales tax 2");
    assert_eq!(b.get("/companies/1/tax-rates").await.1.as_array().unwrap().len(), 2);

    // An assistant can look it up and is told which of the company's rates it is. Adding one is the owner's.
    let agent = b.post("/tokens", json!({ "role": "interactive", "label": "a" })).await.1["token"].as_str().unwrap().to_string();
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "look_up_sales_tax", "arguments": { "customer_id": customer } } });
    let request = b.client.post(format!("http://{}/mcp", b.running.addr)).bearer_auth(&agent).header("Accept", "application/json, text/event-stream").header("MCP-Protocol-Version", "2025-06-18");
    let answer = request.json(&call).send().await.unwrap().text().await.unwrap();
    let answer: Value = serde_json::from_str(answer.lines().find_map(|l| l.strip_prefix("data:")).unwrap_or(&answer)).unwrap();
    let told: Value = serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((&told["rate_ppm"], &told["tax_rate_id"]), (&json!(87_500), &rate["id"]), "{told}");
    assert_eq!(b.send(&agent, "POST", "/companies/1/sales-tax/use", Some(used)).await.0, StatusCode::FORBIDDEN);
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
    assert!(b.get(&format!("/companies/1/sales-tax/customers/{vague}")).await.1["problem"].as_str().unwrap().starts_with("the address should end with"));
    assert_eq!(b.look_up(vague, today()).await.0, StatusCode::BAD_REQUEST);
    let (_, exempt) = b.post("/companies/1/customers", json!({ "name": "Initech LLC", "address": "7 Example St\nSpringfield, CA 90001", "tax_exempt": true })).await;
    assert!(b.look_up(exempt["id"].as_i64().unwrap(), today()).await.1["error"].as_str().unwrap().contains("pays no sales tax"));
    assert!(b.take_asked().is_empty());
}
