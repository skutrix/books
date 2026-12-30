//! The Skutrix Books backend: HTTP API for the UI and an MCP endpoint for agents,
//! both on one local port and both authenticated by role-bearing tokens.

pub mod api;
pub mod assistants;
pub mod backup;
pub mod bridge;
pub mod connectors;
pub mod export;
pub mod folder;
pub mod invoicepdf;
mod invoicing;
pub mod live;
pub mod mail;
pub mod mailboxes;
pub mod mailsend;
pub mod mcp;
pub mod paylinks;
pub mod port;
pub mod salestax;
pub mod secrets;
pub mod updates;
pub mod vendorfeeds;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use skutrix_books_store::Store;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

pub struct Config {
    /// Holds `books.db`. Created if missing.
    pub data_dir: PathBuf,
    pub addr: SocketAddr,
    /// Built UI to serve at `/`, if any.
    pub web_dir: Option<PathBuf>,
    /// Run the job harness, which launches agent CLIs for queued and automatic jobs.
    pub run_harness: bool,
    /// Where keys for outside services are kept. `None` is the operating system's secret store.
    pub secrets: Option<Arc<dyn secrets::SecretStore>>,
    /// The services accounts can be connected to. `None` is the standard set.
    pub connectors: Option<Vec<Arc<dyn connectors::ApiConnector>>>,
    /// The vendors that can be connected. `None` is the standard set.
    pub vendor_feeds: Option<Vec<Arc<dyn vendorfeeds::DocumentConnector>>>,
    /// Who sales tax rates can be looked up with. `None` is the standard set.
    pub tax_providers: Option<Vec<Arc<dyn salestax::TaxProvider>>>,
    /// How mailboxes are read. `None` is IMAP over TLS.
    pub mail: Option<Arc<dyn mail::MailReader>>,
    /// How invoices are sent. `None` is SMTP over TLS.
    pub smtp: Option<mailsend::Smtp>,
    /// The agent CLIs for jobs and the chat. `None` is the standard set.
    pub clis: Option<skutrix_books_harness::Clis>,
    /// The desktop app around the server, if there is one.
    pub shell: Option<Arc<dyn folder::Shell>>,
    /// Where the published versions are listed. `None` is this project's releases on GitHub.
    pub releases: Option<String>,
}

/// What goes into the log: what RUST_LOG asks for, but never what passes between the app and a mail server,
/// which `async-imap` would write down with the password and the mail itself.
pub fn log_filter(asked: Option<String>) -> String {
    format!("{},async_imap::imap_stream=off", asked.unwrap_or_else(|| "info".into()))
}

pub struct Running {
    pub addr: SocketAddr,
    /// A fresh human-role token for the local UI. Earlier UI tokens are revoked.
    pub ui_token: String,
    pub store: Arc<Store>,
    pub task: tokio::task::JoinHandle<()>,
    pub harness: Option<tokio::task::JoinHandle<()>>,
    pub sync: Option<tokio::task::JoinHandle<()>>,
    chat: assistants::AppChat,
    lock: folder::Lock,
}

impl Running {
    /// Stops serving and stops the harness. A run in progress is recorded as
    /// failed the next time the app starts.
    pub async fn stop(&self) {
        for background in [&self.harness, &self.sync].into_iter().flatten() {
            background.abort();
        }
        if let Some(chat) = &self.chat.0 {
            if let Err(err) = chat.stop().await {
                tracing::warn!(error = %err, "the chat could not be ended");
            }
        }
        self.task.abort();
        self.store.close().await;
        self.lock.release();
    }
}

async fn authenticate(State(store): State<Arc<Store>>, mut request: Request, next: Next) -> Response {
    // Browsers send unauthenticated preflight requests; the CORS layer answers them.
    if request.method() == Method::OPTIONS {
        return next.run(request).await;
    }
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let actor = match token {
        Some(token) => store.authenticate(token).await,
        None => Ok(None),
    };
    match actor {
        Ok(Some(actor)) => {
            request.extensions_mut().insert(actor);
            next.run(request).await
        }
        Ok(None) => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))],
            Json(json!({ "error": "a valid bearer token is required" })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!(error = %err, "token lookup failed");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "token lookup failed" }))).into_response()
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn router(store: Arc<Store>, live: live::Live, chat: assistants::AppChat, connections: connectors::Connections, mailboxes: mailboxes::Mailboxes, vendors: vendorfeeds::VendorFeeds, taxes: salestax::SalesTaxes, folder: folder::Folder, updates: updates::Updates, web_dir: Option<PathBuf>, instance: String) -> Router {
    let mcp_live = live.clone();
    let mcp_mailboxes = mailboxes.clone();
    let mcp_vendors = vendors.clone();
    let mcp_taxes = taxes.clone();
    let mcp_store = store.clone();
    let mcp_connections = connections.clone();
    // Stateless: every request carries its own token, so no session can outlive a credential.
    let mcp_config = StreamableHttpServerConfig::default().with_legacy_session_mode(false).with_json_response(true);
    let mcp_service = StreamableHttpService::new(
        move || Ok(mcp::BooksMcp { store: mcp_store.clone(), connections: mcp_connections.clone(), mailboxes: mcp_mailboxes.clone(), vendors: mcp_vendors.clone(), taxes: mcp_taxes.clone(), live: mcp_live.clone() }),
        Arc::new(LocalSessionManager::default()),
        mcp_config,
    );

    let protected = Router::new()
        .nest("/api", api::router().merge(assistants::router()).merge(invoicing::router()).merge(salestax::router()).merge(paylinks::router()).merge(mailsend::router()).with_state(store.clone()).layer(axum::Extension(connections)).layer(axum::Extension(mailboxes)).layer(axum::Extension(vendors)).layer(axum::Extension(taxes)).layer(axum::Extension(folder)).layer(axum::Extension(updates)).layer(axum::Extension(live)).layer(axum::Extension(chat)))
        .nest_service("/mcp", mcp_service)
        .layer(middleware::from_fn_with_state(store, authenticate));

    let cors = CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let mut app = Router::new().route("/health", get(move || async move { Json(json!({ "ok": true, "app": "skutrix-books", "instance": instance })) })).merge(protected);
    if let Some(dir) = web_dir {
        app = app.fallback_service(ServeDir::new(&dir).fallback(ServeFile::new(dir.join("index.html"))));
    }
    app.layer(cors)
}

/// Opens the database, binds the port, and serves in a background task.
pub async fn start(config: Config) -> anyhow::Result<Running> {
    std::fs::create_dir_all(&config.data_dir)?;
    // Both before the books are touched, so that a failed start changes nothing in them.
    let lock = folder::Lock::take(&config.data_dir)?;
    let listener = port::listen(config.addr).await?;
    let store = Arc::new(Store::open(&config.data_dir.join("books.db")).await?);
    let ui_token = store.rotate_ui_token().await?.token;
    let addr = listener.local_addr()?;
    let secrets = config.secrets.unwrap_or_else(|| Arc::new(secrets::OsSecrets::new("skutrix-books")));
    let mailboxes = mailboxes::Mailboxes::new(secrets.clone(), config.mail.unwrap_or_else(|| Arc::new(mail::Imap::new())), config.smtp.unwrap_or_default());
    let vendors = vendorfeeds::VendorFeeds::new(secrets.clone(), config.vendor_feeds.unwrap_or_else(vendorfeeds::standard));
    let connections = connectors::Connections::new(secrets, config.connectors.unwrap_or_else(connectors::standard));
    let dir = std::path::absolute(&config.data_dir).unwrap_or_else(|_| config.data_dir.clone());
    let taxes = salestax::SalesTaxes::new(config.tax_providers.unwrap_or_else(|| salestax::standard(&dir)));
    let backup = backup::Backup::new(dir.clone());
    let updates = updates::Updates::new(&dir, config.releases);
    let desktop = config.shell.is_some();
    let live = live::Live::new(store.clone(), config.shell.clone());
    // A chat a previous process was stopped in cannot be going on.
    store.end_chats().await?;
    let mcp_url = format!("http://{addr}/mcp");
    let chat = assistants::AppChat(addr.ip().is_loopback().then(|| {
        let config = skutrix_books_harness::ChatConfig { mcp_url: mcp_url.clone(), dir: dir.join("chat"), clis: config.clis.clone().unwrap_or_else(skutrix_books_harness::standard_clis) };
        Arc::new(skutrix_books_harness::Chat::new(store.clone(), config))
    }));
    let folder = folder::Folder { dir, port: addr.port(), shell: config.shell, backup: backup.clone(), last_export: Default::default() };
    // A new name each time, so that the bridge knows the server with its books from any other. It says nothing about them.
    let instance = hex::encode(rand::random::<[u8; 8]>());
    let app = router(store.clone(), live, chat.clone(), connections.clone(), mailboxes.clone(), vendors.clone(), taxes, folder, updates.clone(), config.web_dir, instance.clone());
    let task = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::error!(error = %err, "server stopped");
        }
    });
    if let Err(err) = port::note_running(&config.data_dir, addr.port(), &instance) {
        tracing::warn!(error = %err, "the port in use could not be noted; the Claude desktop app will not find these books");
    }
    tracing::info!(%addr, "Skutrix Books server listening");
    let harness = config.run_harness.then(|| {
        let mut harness_config = skutrix_books_harness::HarnessConfig::new(mcp_url, config.data_dir.join("runs"));
        if let Some(clis) = config.clis {
            harness_config.clis = clis;
        }
        skutrix_books_harness::Harness::new(store.clone(), harness_config).spawn()
    });
    // Scheduled pulls run only alongside the harness, which is to say in the app and not in tests.
    let sync = config.run_harness.then(|| {
        let store = store.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
            loop {
                tick.tick().await;
                connections.sync_due(&store).await;
                connections.close_links_due(&store).await;
                mailboxes.check_due(&store).await;
                vendors.check_due(&store).await;
                backup.run_due(&store).await;
                if desktop {
                    updates.check_due().await;
                }
            }
        })
    });
    Ok(Running { addr, ui_token, store, task, harness, sync, chat, lock })
}
