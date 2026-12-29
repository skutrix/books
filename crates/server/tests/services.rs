//! Google Play, App Store Connect and Microsoft billing against stand-ins, with keys made for the test
//! and held in memory instead of the operating system's secret store.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use skutrix_books_server::connectors::{appstore::AppStore, googleplay::GooglePlay, rates::Rates};
use skutrix_books_server::secrets::{MemorySecrets, SecretStore};
use skutrix_books_server::vendorfeeds::microsoft::Microsoft;
use skutrix_books_server::{start, Config, Running};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, RsaKeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_2048_8192_SHA256};
use axum::body::Bytes;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::Client;
use serde_json::{json, Value};

const TENANT: &str = "11111111-2222-3333-4444-555555555555";
const CLIENT: &str = "66666666-7777-8888-9999-000000000000";
const SECRET: &str = "s3cret~value";

/// What the stand-in services hold and what they were asked.
#[derive(Default)]
struct Fake {
    base: String,
    google_key: Vec<u8>,
    apple_key: Vec<u8>,
    /// Name, time written, contents.
    play_reports: Vec<(String, String, Vec<u8>)>,
    apple_reports: HashMap<String, String>,
    invoices: Vec<Value>,
    asked: Vec<String>,
    prepared: usize,
}

type Shared = Arc<Mutex<Fake>>;

fn pem(der: &[u8]) -> String {
    let body: Vec<String> = STANDARD.encode(der).as_bytes().chunks(64).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect();
    format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", body.join("\n"))
}

/// The claims of a signed token, after checking the signature with the service's copy of the key.
fn claims(token: &str, check: impl Fn(&[u8], &[u8]) -> bool) -> (Value, Value) {
    let (signed, signature) = token.rsplit_once('.').unwrap();
    assert!(check(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap()), "the signature is wrong");
    let part = |i: usize| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(signed.split('.').nth(i).unwrap()).unwrap()).unwrap();
    (part(0), part(1))
}

fn bearer(headers: &HeaderMap) -> String {
    headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default().to_string()
}

async fn google_token(State(fake): State<Shared>, Form(form): Form<HashMap<String, String>>) -> Response {
    let fake = fake.lock().unwrap();
    let key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, fake.google_key.clone());
    let (header, claims) = claims(&form["assertion"], |m, s| key.verify(m, s).is_ok());
    assert_eq!(header["alg"], "RS256");
    assert!(["books@acme.iam.gserviceaccount.com", "123-compute@developer.gserviceaccount.com"].contains(&claims["iss"].as_str().unwrap()));
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    Json(json!({ "access_token": "google-token", "expires_in": 3600 })).into_response()
}

async fn play_list(State(fake): State<Shared>, Path(bucket): Path<String>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    // The third bucket opens all but the financial reports to this account.
    let closed = bucket == "pubsite_prod_rev_03" && query["prefix"] == "earnings/";
    if bearer(&headers) != "google-token" || !["pubsite_prod_rev_01", "pubsite_prod_rev_03"].contains(&bucket.as_str()) || closed {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": { "code": 403, "message": "books@acme.iam.gserviceaccount.com does not have storage.objects.list access to the Google Cloud Storage bucket." } }))).into_response();
    }
    if query["prefix"] == "stats/" {
        return Json(json!({})).into_response();
    }
    assert_eq!(query["prefix"], "earnings/");
    let fake = fake.lock().unwrap();
    // One to a page, so that paging is exercised.
    let at: usize = query.get("pageToken").map(|t| t.parse().unwrap()).unwrap_or(0);
    let items: Vec<Value> = fake.play_reports.iter().skip(at).take(1).map(|r| json!({ "name": r.0, "updated": r.1 })).collect();
    let mut page = json!({ "items": items });
    if at + 1 < fake.play_reports.len() {
        page["nextPageToken"] = (at + 1).to_string().into();
    }
    Json(page).into_response()
}

async fn play_file(State(fake): State<Shared>, Path((_, name)): Path<(String, String)>, Query(query): Query<HashMap<String, String>>) -> Response {
    assert_eq!(query["alt"], "media");
    let mut fake = fake.lock().unwrap();
    fake.asked.push(name.clone());
    fake.play_reports.iter().find(|r| r.0 == name).unwrap().2.clone().into_response()
}

async fn apple_report(State(fake): State<Shared>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    let mut fake = fake.lock().unwrap();
    let key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, fake.apple_key.clone());
    let (header, claims) = claims(&bearer(&headers), |m, s| key.verify(m, s).is_ok());
    assert_eq!((header["alg"].as_str(), header["kid"].as_str(), claims["aud"].as_str()), (Some("ES256"), Some("KEY1"), Some("appstoreconnect-v1")));
    if query["filter[vendorNumber]"] != "80012345" {
        return (StatusCode::FORBIDDEN, Json(json!({ "errors": [{ "detail": "Not your vendor number." }] }))).into_response();
    }
    assert_eq!((query["filter[regionCode]"].as_str(), query["filter[reportType]"].as_str()), ("ZZ", "FINANCIAL"));
    let month = query["filter[reportDate]"].clone();
    fake.asked.push(month.clone());
    match fake.apple_reports.get(&month) {
        None => (StatusCode::NOT_FOUND, Json(json!({ "errors": [{ "detail": "There were no sales for the date specified." }] }))).into_response(),
        Some(report) => {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gz.write_all(report.as_bytes()).unwrap();
            gz.finish().unwrap().into_response()
        }
    }
}

async fn ecb(State(fake): State<Shared>, Path(day): Path<String>, Query(query): Query<HashMap<String, String>>) -> Response {
    fake.lock().unwrap().asked.push(format!("rate {} {day}", query["base"]));
    // The bank publishes no rate for the dirham; the second source has it.
    if query["base"] == "EUR" { Json(json!({ "rates": { "USD": 1.10 } })).into_response() } else { StatusCode::NOT_FOUND.into_response() }
}

async fn other_rates(Path((_, code)): Path<(String, String)>) -> Json<Value> {
    assert_eq!(code, "aed.json");
    Json(json!({ "aed": { "usd": 0.25 } }))
}

async fn microsoft_token(Path(tenant): Path<String>, Form(form): Form<HashMap<String, String>>) -> Response {
    if tenant != TENANT || form["client_secret"] != SECRET {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret provided.\r\nTrace ID: 1" }))).into_response();
    }
    assert_eq!((form["grant_type"].as_str(), form["scope"].as_str()), ("client_credentials", "https://management.azure.com/.default"));
    Json(json!({ "access_token": "microsoft-token" })).into_response()
}

async fn billing(State(fake): State<Shared>, Path(rest): Path<String>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Response {
    assert_eq!(bearer(&headers), "microsoft-token");
    let mut fake = fake.lock().unwrap();
    fake.asked.push(rest.clone());
    match rest.as_str() {
        "billingAccounts" => Json(json!({ "value": [{ "name": "acct:1" }] })).into_response(),
        "billingAccounts/acct:1/invoices" => {
            // This stand-in reads dates the way the documentation's text says, not its sample.
            if query["periodStartDate"].len() == 10 && query["periodStartDate"].as_bytes()[4] == b'-' {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "bad date" } }))).into_response();
            }
            Json(json!({ "value": fake.invoices })).into_response()
        }
        "waiting" => {
            fake.prepared += 1;
            if fake.prepared < 2 {
                return (StatusCode::ACCEPTED, [("location", format!("{}/providers/Microsoft.Billing/waiting", fake.base)), ("retry-after", "0".into())]).into_response();
            }
            Json(json!({ "url": format!("{}/blob/G100", fake.base) })).into_response()
        }
        other => panic!("not expected: {other}"),
    }
}

async fn billing_download(State(fake): State<Shared>, Path(rest): Path<String>, headers: HeaderMap) -> Response {
    assert_eq!(bearer(&headers), "microsoft-token");
    assert_eq!(rest, "billingAccounts/acct:1/invoices/G100/download");
    let fake = fake.lock().unwrap();
    (StatusCode::ACCEPTED, [("location", format!("{}/providers/Microsoft.Billing/waiting", fake.base)), ("retry-after", "0".into())]).into_response()
}

async fn blob(headers: HeaderMap) -> Bytes {
    assert!(headers.get("authorization").is_none(), "the token is not sent to where files are kept");
    Bytes::from_static(b"Microsoft Corporation\nInvoice\nInvoice number: G100\nInvoice date: 02/09/2026\nTotal Amount USD 45.10\nPayment due\n")
}

struct World {
    _dir: tempfile::TempDir,
    running: Running,
    fake: Shared,
    secrets: Arc<MemorySecrets>,
    google_pem: String,
    apple_pem: String,
    client: Client,
    company: i64,
}

impl World {
    async fn new() -> Self {
        let google = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let apple = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let apple_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, apple.as_ref()).unwrap();
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let fake: Shared = Arc::new(Mutex::new(Fake {
            base: base.clone(),
            google_key: google.public_key().as_ref().to_vec(),
            apple_key: apple_pair.public_key().as_ref().to_vec(),
            ..Default::default()
        }));
        let app = Router::new()
            .route("/google/token", post(google_token))
            .route("/storage/v1/b/{bucket}/o", get(play_list))
            .route("/storage/v1/b/{bucket}/o/{name}", get(play_file))
            .route("/v1/financeReports", get(apple_report))
            .route("/v1/{day}", get(ecb))
            .route("/{package}/v1/currencies/{file}", get(other_rates))
            .route("/{tenant}/oauth2/v2.0/token", post(microsoft_token))
            .route("/providers/Microsoft.Billing/{*rest}", get(billing).post(billing_download))
            .route("/blob/{id}", get(blob))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let running = start(Config {
            data_dir: dir.path().to_path_buf(),
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            web_dir: None,
            run_harness: false,
            secrets: Some(secrets.clone()),
            connectors: Some(vec![Arc::new(GooglePlay::new(format!("{base}/google/token"), base.clone())), Arc::new(AppStore::new(base.clone(), Rates::new(base.clone(), base.clone())))]),
            vendor_feeds: Some(vec![Arc::new(Microsoft::new(base.clone(), base.clone()))]),
            tax_providers: None,
            mail: None,
            smtp: None,
            clis: None,
            shell: None,
            releases: None,
        })
        .await
        .unwrap();
        let mut world = World { _dir: dir, running, fake, secrets, google_pem: pem(AsDer::as_der(&google).unwrap().as_ref()), apple_pem: pem(apple.as_ref()), client: Client::new(), company: 0 };
        let (_, company) = world.owner("POST", "/companies", json!({ "name": "Acme Inc", "entity_type": "c_corp", "tax_basis": "cash" })).await;
        world.company = company["id"].as_i64().unwrap();
        world
    }

    async fn api(&self, token: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = self.client.request(method.parse().unwrap(), format!("http://{}/api{path}", self.running.addr)).bearer_auth(token);
        let response = if body.is_null() { request } else { request.json(&body) }.send().await.unwrap();
        (StatusCode::from_u16(response.status().as_u16()).unwrap(), response.json().await.unwrap_or(Value::Null))
    }

    async fn owner(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.api(&self.running.ui_token, method, path, body).await
    }

    /// Adds a platform with the accounts the app suggests.
    async fn add_platform(&self, feed: &str, start: &str) -> Value {
        let base = format!("/companies/{}/platforms", self.company);
        let (_, all) = self.owner("GET", &base, Value::Null).await;
        let offer = all["offers"].as_array().unwrap().iter().find(|o| o["feed"] == feed).unwrap().clone();
        let mut body = json!({ "feed": feed, "start_date": start, "accounts": {} });
        for account in offer["accounts"].as_array().unwrap().iter().filter(|a| !a["suggested"].is_null()) {
            let role = account["role"].as_str().unwrap();
            if role == "clearing" { body["clearing"] = account["suggested"].clone() } else { body["accounts"][role] = account["suggested"].clone() }
        }
        let (status, added) = self.owner("POST", &base, body).await;
        assert_eq!(status, StatusCode::OK, "{added}");
        added
    }

    async fn platform(&self) -> Value {
        self.owner("GET", &format!("/companies/{}/platforms", self.company), Value::Null).await.1["platforms"][0].clone()
    }
}

fn zipped(name: &str, text: &str) -> Vec<u8> {
    let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&wide).unwrap();
    zip.finish().unwrap().into_inner()
}

const PLAY_HEADER: &str = "Description,Transaction Date,Transaction Time,Tax Type,Transaction Type,Product Title,Sku Id,Merchant Currency,Amount (Merchant Currency)";

#[tokio::test]
async fn google_play_earnings_are_read_from_the_bucket_and_booked() {
    let w = World::new().await;
    let play = w.add_platform("google_play", "2026-02-01").await;
    let bank = play["bank_account_id"].as_i64().unwrap();
    let connection = format!("/companies/{}/bank-accounts/{bank}/connection", w.company);
    let report = |order: &str, day: &str| format!("{PLAY_HEADER}\n{order},\"{day}\",9:00:00 AM PST,,Charge,Pro,pro,USD,10.00\n{order},\"{day}\",9:00:00 AM PST,,Google fee,Pro,pro,USD,-1.50\n");
    w.fake.lock().unwrap().play_reports = vec![
        ("earnings/earnings_202601_1-1.zip".into(), "2026-02-05T00:00:00Z".into(), zipped("a.csv", &report("GPA.1", "Jan 5, 2026"))),
        ("earnings/earnings_202602_1-1.zip".into(), "2026-03-05T00:00:00Z".into(), zipped("b.csv", &report("GPA.2", "Feb 5, 2026"))),
    ];
    let account = json!({ "type": "service_account", "client_email": "books@acme.iam.gserviceaccount.com", "private_key": w.google_pem, "token_uri": "https://elsewhere.example/token" }).to_string();
    let entered = |bucket: &str, key: &str| json!({ "credentials": { "bucket": bucket, "service_account": key } });

    // What cannot work is refused before anything is kept, and never repeated.
    let (status, refused) = w.owner("POST", &format!("{connection}/connect"), entered("gs://pubsite_prod_rev_02/earnings/", &account)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused.to_string().contains("books@acme.iam.gserviceaccount.com does not have storage.objects.list access"), "{refused}");
    assert!(refused.to_string().contains("pubsite_prod_rev_02 exists, but Google gives books@acme.iam.gserviceaccount.com none"), "{refused}");
    let by_machine = account.replace("books@acme.iam", "123-compute@developer");
    let (_, wrong_account) = w.owner("POST", &format!("{connection}/connect"), entered("gs://pubsite_prod_rev_02", &by_machine)).await;
    assert!(wrong_account.to_string().contains("it is of 123-compute@developer.gserviceaccount.com, an account Google Cloud made by itself"), "{wrong_account}");
    let (_, partly) = w.owner("POST", &format!("{connection}/connect"), entered("gs://pubsite_prod_rev_03", &account)).await;
    assert!(partly.to_string().contains("but not the financial ones"), "{partly}");
    assert!(refused.to_string().contains("Users and permissions") && !refused.to_string().contains("PRIVATE"), "{refused}");
    assert!(w.owner("POST", &format!("{connection}/connect"), entered("gs://pubsite_prod_rev_01", "{}")).await.0.is_client_error());
    assert!(w.secrets.is_empty());

    let (status, connected) = w.owner("POST", &format!("{connection}/connect"), entered("gs://pubsite_prod_rev_01/earnings/", &account)).await;
    assert_eq!(status, StatusCode::OK, "{connected}");
    assert_eq!(connected["credential_hint"], "books@acme.iam.gserviceaccount.com");

    let (status, synced) = w.owner("POST", &format!("{connection}/sync"), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    assert_eq!((synced["new_transactions"].as_i64(), synced["auto_posted"].as_i64()), (Some(2), Some(2)));
    assert_eq!(w.fake.lock().unwrap().asked, ["earnings/earnings_202602_1-1.zip"], "January is before the start");
    assert_eq!(w.platform().await["clearing_cents"], 850);

    // The next sync reads only what Google wrote since, and a report sent again adds only what is new in it.
    let both = format!("{}{}", report("GPA.2", "Feb 5, 2026"), report("GPA.3", "Feb 6, 2026").split_once('\n').unwrap().1);
    w.fake.lock().unwrap().play_reports[1] = ("earnings/earnings_202602_1-1.zip".into(), "2026-03-09T00:00:00Z".into(), zipped("b.csv", &both));
    let (_, again) = w.owner("POST", &format!("{connection}/sync"), Value::Null).await;
    assert_eq!((again["new_transactions"].as_i64(), again["duplicates_skipped"].as_i64()), (Some(2), Some(2)), "{again}");
    w.owner("POST", &format!("{connection}/sync"), Value::Null).await;
    assert_eq!(w.fake.lock().unwrap().asked.len(), 2);

    // The same file chosen by hand, still zipped, adds nothing.
    let file = STANDARD.encode(zipped("b.csv", &both));
    let (status, imported) = w.owner("POST", &format!("/companies/{}/bank-accounts/{bank}/import", w.company), json!({ "filename": "earnings.zip", "content_base64": file })).await;
    assert_eq!((status, imported["new_transactions"].as_i64()), (StatusCode::OK, Some(0)), "{imported}");
}

#[tokio::test]
async fn app_store_reports_are_split_into_sales_and_commission_in_dollars() {
    let w = World::new().await;
    let start = chrono::Utc::now().date_naive() - chrono::Duration::days(70);
    let app = w.add_platform("app_store", &start.to_string()).await;
    let connection = format!("/companies/{}/bank-accounts/{}/connection", w.company, app["bank_account_id"]);
    let ended = start + chrono::Duration::days(30);
    let row = |share: &str, currency: &str, country: &str| format!("09/27/2026\t{}\t\t\tpro\t1\t{share}\t{share}\t{currency}\tS\t1\tAcme\tPro\t\t\tIAY\t\t{country}\t\t\t9.99\t{currency}\n", ended.format("%m/%d/%Y"));
    let header = "Start Date\tEnd Date\tUPC\tISRC/ISBN\tVendor Identifier\tQuantity\tPartner Share\tExtended Partner Share\tPartner Share Currency\tSale or Return\tApple Identifier\tArtist/Show/Developer/Author\tTitle\tLabel/Studio/Network/Developer/Publisher\tGrid\tProduct Type Identifier\tISAN/Other Identifier\tCountry of Sale\tPre-order Flag\tPromo Code\tCustomer Price\tCustomer Currency\n";
    let month = ended.format("%Y-%m").to_string();
    w.fake.lock().unwrap().apple_reports.insert(month.clone(), format!("{header}{}{}{}Total_Rows\t3\n", row("8.50", "USD", "US"), row("8.50", "EUR", "DE"), row("8.50", "AED", "AE")));

    let entered = |vendor: &str| json!({ "credentials": { "issuer_id": "issuer", "key_id": "KEY1", "vendor_number": vendor, "private_key": w.apple_pem } });
    let (_, refused) = w.owner("POST", &format!("{connection}/connect"), entered("80099999")).await;
    assert!(refused.to_string().contains("Finance role"), "{refused}");
    let (status, connected) = w.owner("POST", &format!("{connection}/connect"), entered("80012345")).await;
    assert_eq!(status, StatusCode::OK, "{connected}");

    let (status, synced) = w.owner("POST", &format!("{connection}/sync"), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    assert_eq!((synced["new_transactions"].as_i64(), synced["auto_posted"].as_i64()), (Some(6), Some(6)));
    let platform = w.platform().await;
    // 8.50, EUR 8.50 at 1.10 and AED 8.50 at 0.25; the sale is that divided by 85%.
    assert_eq!(platform["clearing_cents"], 850 + 935 + 213);
    assert_eq!((platform["totals"]["sale"].as_i64(), platform["totals"]["fee"].as_i64()), (Some(1000 + 1100 + 251), Some(-150 - 165 - 38)));
    let asked = w.fake.lock().unwrap().asked.clone();
    assert!(asked.contains(&format!("rate EUR {ended}")), "{asked:?}");

    // A month already read is not asked for again.
    w.fake.lock().unwrap().asked.clear();
    w.owner("POST", &format!("{connection}/sync"), Value::Null).await;
    let asked = w.fake.lock().unwrap().asked.clone();
    assert!(!asked.is_empty() && !asked.contains(&month), "{asked:?}");
}

#[tokio::test]
async fn microsoft_invoices_arrive_and_find_their_payment() {
    let w = World::new().await;
    let company = format!("/companies/{}", w.company);
    let (_, accounts) = w.owner("GET", &format!("{company}/accounts"), Value::Null).await;
    let account = |code: &str| accounts.as_array().unwrap().iter().find(|a| a["code"] == code).unwrap()["id"].clone();
    let (_, bank) = w.owner("POST", &format!("{company}/bank-accounts"), json!({ "name": "Checking", "ledger_account_id": account("1000") })).await;
    let csv = "Date,Description,Amount,Reference\n02/11/2026,MICROSOFT#G100 MSBILL.INFO,-45.10,R1\n";
    w.owner("POST", &format!("{company}/bank-accounts/{}/import", bank["id"]), json!({ "filename": "feb.csv", "csv_text": csv })).await;

    let (_, services) = w.owner("GET", "/vendor-services", Value::Null).await;
    assert_eq!(services[0]["service"], "microsoft");
    let (_, maker) = w.owner("POST", "/tokens", json!({ "role": "maker", "label": "maker" })).await;
    let maker = maker["token"].as_str().unwrap().to_string();
    let (status, vendor) = w.owner("POST", &format!("{company}/vendors"), json!({ "name": "Microsoft", "names": ["MSFT"] })).await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let connection = format!("{company}/vendors/{}/connection", vendor["id"]);
    let entered = |secret: &str| json!({ "service": "microsoft", "credentials": { "tenant_id": TENANT, "client_id": CLIENT, "client_secret": secret } });

    assert_eq!(w.api(&maker, "POST", &format!("{connection}/connect"), entered(SECRET)).await.0, StatusCode::FORBIDDEN);
    let (_, refused) = w.owner("POST", &format!("{connection}/connect"), entered("mistyped")).await;
    assert!(refused.to_string().contains("AADSTS7000215") && !refused.to_string().contains("mistyped\"") && !refused.to_string().contains("Trace"), "{refused}");
    assert!(w.secrets.is_empty());
    let (status, connected) = w.owner("POST", &format!("{connection}/connect"), entered(SECRET)).await;
    assert_eq!(status, StatusCode::OK, "{connected}");
    assert!(!connected.to_string().contains(SECRET) && connected.get("secret_ref").is_none());
    let kept = w.secrets.names();
    assert!(kept.len() == 1 && w.secrets.get(&kept[0]).unwrap().unwrap().contains(SECRET));

    let invoice = |name: &str, status: &str, total: f64| json!({ "name": name, "properties": { "invoiceDate": "2026-02-09T00:00:00Z", "status": status, "totalAmount": { "currency": "USD", "value": total } } });
    w.fake.lock().unwrap().invoices = vec![invoice("G100", "Paid", 45.1), invoice("G101", "Void", 12.0), invoice("G102", "Paid", 0.0)];
    let (status, checked) = w.api(&maker, "POST", &format!("{connection}/check"), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!((checked["listed"].as_i64(), checked["kept"].as_i64(), checked["matched"].as_i64()), (Some(1), Some(1), Some(1)), "{checked}");
    let (_, lines) = w.owner("GET", &format!("{company}/bank-transactions"), Value::Null).await;
    assert_eq!(lines[0]["documents"], 1);

    // It is taken once, and the page says how the last check went.
    let (_, again) = w.api(&maker, "POST", &format!("{connection}/check"), Value::Null).await;
    assert_eq!((again["kept"].as_i64(), again["already_kept"].as_i64()), (Some(0), Some(0)), "{again}");
    let (_, page) = w.owner("GET", &format!("{company}/vendors/{}", vendor["id"]), Value::Null).await;
    assert_eq!(page["connection"]["last_summary"]["listed"], 1, "{page}");

    // A vendor is removed only after its credentials are.
    assert_eq!(w.owner("POST", &format!("{company}/vendors/{}/remove", vendor["id"]), Value::Null).await.0, StatusCode::CONFLICT);
    w.owner("POST", &format!("{connection}/disconnect"), Value::Null).await;
    assert!(w.secrets.is_empty());
    assert_eq!(w.owner("POST", &format!("{company}/vendors/{}/remove", vendor["id"]), Value::Null).await.0, StatusCode::OK);
}
