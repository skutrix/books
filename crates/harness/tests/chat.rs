//! The chat in the app: a program in a real terminal, reached the way the window reaches it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use skutrix_books_harness::{Chat, ChatConfig, ChatState, CliSpec};
use skutrix_books_server::{start, Config, Running};
use skutrix_books_store::{Billing, ProviderPatch};

struct World {
    dir: tempfile::TempDir,
    running: Running,
    chat: Arc<Chat>,
}

impl World {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { data_dir: dir.path().join("data"), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None };
        let running = start(config).await.unwrap();
        let fake = CliSpec { name: "Fake".into(), program: env!("CARGO_BIN_EXE_skutrix-books-fake-agent").into(), chat_args: ["--mode", "chat"].map(String::from).to_vec(), key_vars: vec!["SKUTRIX_BOOKS_FAKE_KEY".into()], ..CliSpec::claude() };
        let config = ChatConfig { mcp_url: format!("http://{}/mcp", running.addr), dir: dir.path().join("chat"), clis: BTreeMap::from([("fake".into(), fake)]) };
        World { chat: Arc::new(Chat::new(running.store.clone(), config)), dir, running }
    }

    /// Reads until the text is there. A terminal asks where its cursor is before it lets a program go on; the
    /// window's terminal answers that by itself, and here it is done by hand.
    async fn until(&self, text: &str) -> String {
        let mut reader = self.chat.read(0).unwrap();
        let mut seen = String::new();
        let mut answered = false;
        let found = tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(piece) = reader.next().await {
                seen.push_str(&String::from_utf8_lossy(&piece));
                if !answered && seen.contains("\u{1b}[6n") {
                    answered = true;
                    let _ = self.chat.write(b"\x1b[1;1R".to_vec()).await;
                }
                if seen.contains(text) {
                    return true;
                }
            }
            false
        })
        .await;
        assert_eq!(found, Ok(true), "{text:?} in {seen:?}");
        seen
    }

    async fn working_chat_tokens(&self) -> usize {
        let owner = self.running.store.authenticate(&self.running.ui_token).await.unwrap().unwrap();
        self.running.store.tokens(&owner).await.unwrap().iter().filter(|t| t.status == "active" && t.label == "Fake in the app").count()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_runs_in_a_terminal_with_its_own_access() {
    std::env::set_var("SKUTRIX_BOOKS_FAKE_KEY", "not a real key");
    let w = World::new().await;
    assert_eq!((w.chat.status().state, w.chat.status().resumable), (ChatState::None, Vec::<String>::new()));
    assert!(w.chat.start("nothing", false, 80, 24).await.is_err());

    let started = w.chat.start("fake", false, 80, 24).await.unwrap();
    assert_eq!(started.state, ChatState::Running);
    let seen = w.until("ready.").await;
    for line in ["placeholder true", "role \"interactive\"", "resumed false", "model None", "key false"] {
        assert!(seen.contains(line), "{line:?} in {seen:?}");
    }
    assert_eq!(w.working_chat_tokens().await, 1);
    let kept = std::fs::read_to_string(w.dir.path().join("chat/mcp.json")).unwrap();
    assert!(!kept.contains("abk_"), "no token is left in a file");

    w.chat.write(b"hello\r".to_vec()).await.unwrap();
    w.until("heard <hello>").await;
    w.chat.resize(120, 40).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async { while w.chat.status().resumable != ["fake"] { tokio::time::sleep(Duration::from_millis(100)).await } }).await.expect("there is something to go on with");

    // Another chat takes the place of this one, with the settings as they are now.
    let owner = w.running.store.authenticate(&w.running.ui_token).await.unwrap().unwrap();
    let patch = ProviderPatch { billing: Some(Billing::ApiKey), chat_model: Some("opus".into()), chat_effort: Some("high".into()), ..Default::default() };
    w.running.store.update_provider_setting(&owner, "fake", patch).await.unwrap();
    let next = w.chat.start("fake", true, 80, 24).await.unwrap();
    assert_eq!((next.number, next.state), (started.number + 1, ChatState::Running));
    let seen = w.until("ready.").await;
    for line in ["resumed true", "model Some(\"opus\")", "effort Some(\"high\")", "key true"] {
        assert!(seen.contains(line), "{line:?} in {seen:?}");
    }
    assert_eq!(w.working_chat_tokens().await, 1, "the chat before has lost its access");

    assert_eq!(w.chat.stop().await.unwrap().state, ChatState::Ended);
    assert_eq!(w.working_chat_tokens().await, 0);
    assert!(w.chat.write(b"x".to_vec()).await.is_err());

    // One that ends by itself is seen to.
    w.chat.start("fake", false, 80, 24).await.unwrap();
    w.until("ready.").await;
    w.chat.write(b"bye\r".to_vec()).await.unwrap();
    let mut rest = w.chat.read(0).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async { while rest.next().await.is_some() {} }).await.expect("the output ends with the program");
    assert_eq!(w.chat.status().state, ChatState::Ended);
    tokio::time::timeout(Duration::from_secs(5), async { while w.working_chat_tokens().await > 0 { tokio::time::sleep(Duration::from_millis(50)).await } }).await.expect("its access ends with it");
}
