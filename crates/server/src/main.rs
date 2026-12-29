//! Headless server: the same backend the desktop app embeds, without a window.

use std::net::SocketAddr;
use std::path::PathBuf;

use skutrix_books_core::Role;
use skutrix_books_server::{bridge, port, start, Config};
use skutrix_books_store::{Store, TokenRequest};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "skutrix-books-server", version, about = "Skutrix Books backend: HTTP API and MCP endpoint")]
struct Cli {
    /// Folder holding books.db.
    #[arg(long, global = true, default_value = "data")]
    data_dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server until interrupted.
    Serve {
        /// Address to listen on. Defaults to 127.0.0.1 and the port chosen for these books, 47615 at first.
        #[arg(long)]
        addr: Option<SocketAddr>,
        /// Serve a built UI from this folder.
        #[arg(long)]
        web_dir: Option<PathBuf>,
        /// Print the UI token, for running the UI in a browser during development.
        #[arg(long)]
        show_ui_token: bool,
        /// Do not launch agent CLIs for jobs; runs stay queued.
        #[arg(long)]
        no_harness: bool,
    },
    /// Connect a program that starts local MCP servers to the Skutrix Books already running with these books. The token is read from SKUTRIX_BOOKS_TOKEN.
    Mcp,
    /// Create an access token and print it once.
    Token {
        /// maker, reviewer, interactive, or human.
        #[arg(long)]
        role: String,
        #[arg(long)]
        label: String,
        /// Lifetime in seconds. Omit for a token that does not expire.
        #[arg(long)]
        ttl: Option<i64>,
        #[arg(long)]
        job_id: Option<String>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // To stderr: the bridge's stdout is for messages only.
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_env_filter(skutrix_books_server::log_filter(std::env::var("RUST_LOG").ok())).init();
    let cli = Cli::parse();
    match cli.command {
        Command::Serve { addr, web_dir, show_ui_token, no_harness } => {
            let addr = addr.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], port::saved(&cli.data_dir))));
            let running = start(Config { data_dir: cli.data_dir, addr, web_dir, run_harness: !no_harness, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None }).await?;
            println!("Skutrix Books listening on http://{}", running.addr);
            println!("MCP endpoint: http://{}/mcp", running.addr);
            if show_ui_token {
                println!("UI token: {}", running.ui_token);
            }
            tokio::signal::ctrl_c().await?;
            running.stop().await;
        }
        Command::Mcp => bridge::run(&cli.data_dir).await?,
        Command::Token { role, label, ttl, job_id } => {
            let role = Role::parse(&role).ok_or_else(|| anyhow::anyhow!("unknown role {role:?}"))?;
            std::fs::create_dir_all(&cli.data_dir)?;
            let store = Store::open(&cli.data_dir.join("books.db")).await?;
            let issued = store.issue_token(role, TokenRequest { label, job_id, ttl_seconds: ttl, ..Default::default() }).await?;
            println!("{}", issued.token);
            store.close().await;
        }
    }
    Ok(())
}
