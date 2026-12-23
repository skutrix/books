//! The chat in the app's window: the owner's own agent CLI in a terminal, as if they had started it themselves.
//! The app draws its screen and passes on what is typed. It never reads the CLI's sign-in, and what the CLI may
//! do in the books is decided by its token, as for every other assistant.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skutrix_books_store::{IssuedToken, Store};
use anyhow::{bail, Context};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tokio::sync::watch;

use crate::clis::{CliSpec, Dialect, TOKEN_VAR};
use crate::{mcp_config, resolve_clis, Clis};

/// How much of the output is kept, to draw the screen again when the window is reloaded.
const KEPT: usize = 512 * 1024;

/// What the assistant is told about where it is.
const CHAT_GUIDE: &str = "\
You are in a chat pane inside Skutrix Books, the owner's bookkeeping app. The owner sees the app's pages right beside this chat, and you work on the same books through the Skutrix Books MCP tools, which are the only tools you have. Call get_guide before your first piece of work.

Work with the app, not only with text:
- get_view tells you what the owner has open. When they say \"this\", \"here\" or \"that transaction\", look there first.
- show_page opens a page or a record beside the chat. Show the thing you are talking about instead of describing it at length.
- ask_owner puts a question with buttons in the app and gives you the answer, or tells you that the owner has decided a proposal or attached a document. Use it when you need that before you can go on. For ordinary conversation just write here.
- The app updates its pages by itself whenever the books change. Never tell the owner to refresh.

Only the owner approves. You propose, and they decide in the app or have the review job do it. The pane is narrow: keep answers short and avoid wide tables.
";

/// Matches the app's own light look; everything else about the CLI is left as it is.
const CHAT_SETTINGS: &str = r#"{ "theme": "light" }"#;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatState {
    /// None was started since the app was.
    None,
    Running,
    Ended,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatStatus {
    pub state: ChatState,
    pub cli: Option<String>,
    /// Tells one chat from the next.
    pub number: u64,
    /// The range of the output that can still be read.
    pub from: u64,
    pub to: u64,
    /// The CLIs that have an earlier chat to go on with.
    pub resumable: Vec<String>,
}

#[derive(Default)]
struct Output {
    kept: Vec<u8>,
    /// How many bytes came before `kept`.
    dropped: u64,
    ended: bool,
}

struct Session {
    number: u64,
    cli: String,
    output: Mutex<Output>,
    /// Raised whenever there is more to read, or no more to come.
    news: watch::Sender<u64>,
    writer: Mutex<Box<dyn Write + Send>>,
    /// Gone once the program has ended, which is what closes the terminal on Windows.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
}

impl Session {
    fn add(&self, bytes: &[u8]) {
        let mut output = self.output.lock().unwrap();
        output.kept.extend_from_slice(bytes);
        if output.kept.len() > KEPT {
            let excess = output.kept.len() - KEPT / 2;
            output.kept.drain(..excess);
            output.dropped += excess as u64;
        }
        drop(output);
        self.news.send_modify(|n| *n += 1);
    }

    fn end(&self) {
        self.master.lock().unwrap().take();
        self.output.lock().unwrap().ended = true;
        self.news.send_modify(|n| *n += 1);
    }

    fn ended(&self) -> bool {
        self.output.lock().unwrap().ended
    }
}

/// Follows a chat's output from a place in it.
pub struct Reader {
    session: Arc<Session>,
    news: watch::Receiver<u64>,
    at: u64,
}

impl Reader {
    /// The next piece of output, or `None` when the chat has ended.
    pub async fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            self.news.borrow_and_update();
            {
                let output = self.session.output.lock().unwrap();
                let start = (self.at.max(output.dropped) - output.dropped) as usize;
                if start < output.kept.len() {
                    self.at = output.dropped + output.kept.len() as u64;
                    return Some(output.kept[start..].to_vec());
                }
                if output.ended {
                    return None;
                }
            }
            self.news.changed().await.ok()?;
        }
    }
}

pub struct ChatConfig {
    pub mcp_url: String,
    /// The folder the CLI runs in. The same each time, so that its question whether to trust it is asked once
    /// and earlier chats are found again.
    pub dir: PathBuf,
    pub clis: Clis,
}

pub struct Chat {
    store: Arc<Store>,
    config: ChatConfig,
    session: Mutex<Option<Arc<Session>>>,
    /// One start or stop at a time.
    turn: tokio::sync::Mutex<()>,
}

impl Chat {
    pub fn new(store: Arc<Store>, mut config: ChatConfig) -> Self {
        config.dir = std::path::absolute(&config.dir).unwrap_or(config.dir);
        Chat { store, config, session: Mutex::new(None), turn: tokio::sync::Mutex::new(()) }
    }

    pub fn clis(&self) -> &Clis {
        &self.config.clis
    }

    fn current(&self) -> Option<Arc<Session>> {
        self.session.lock().unwrap().clone()
    }

    fn running(&self) -> anyhow::Result<Arc<Session>> {
        self.current().filter(|s| !s.ended()).context("No chat is open.")
    }

    /// The file that says there was a chat with this CLI. Claude's has the name from when there was no other.
    fn mark(&self, cli: &str) -> PathBuf {
        self.config.dir.join(if cli == "claude" { "started".into() } else { format!("started-{cli}") })
    }

    pub fn status(&self) -> ChatStatus {
        let resumable: Vec<String> = self.config.clis.keys().filter(|cli| self.mark(cli).is_file()).cloned().collect();
        let Some(session) = self.current() else {
            return ChatStatus { state: ChatState::None, cli: None, number: 0, from: 0, to: 0, resumable };
        };
        let output = session.output.lock().unwrap();
        ChatStatus {
            state: if output.ended { ChatState::Ended } else { ChatState::Running },
            cli: Some(session.cli.clone()),
            number: session.number,
            from: output.dropped,
            to: output.dropped + output.kept.len() as u64,
            resumable,
        }
    }

    /// Starts a chat, ending the one there was.
    pub async fn start(&self, cli: &str, resume: bool, cols: u16, rows: u16) -> anyhow::Result<ChatStatus> {
        let _turn = self.turn.lock().await;
        self.end_current().await?;
        let clis = &self.config.clis;
        let Some(spec) = clis.get(cli).filter(|s| !s.chat_args.is_empty()) else { bail!("There is no chat with '{cli}'. Available: {}.", resolve_clis(clis)) };
        let setting = self.store.provider_setting(cli).await?;
        let program = spec.locate(&setting).with_context(|| format!("{} was not found on this computer. Install it, then try again.", spec.name))?;
        let mut options = spec.limits(&program, &setting, true).await.with_context(|| format!("{} was not started", spec.name))?;
        options.extend(spec.options(setting.chat_model.as_deref(), setting.chat_effort.as_deref()));
        let issued = self.store.issue_chat_token(cli, &spec.name).await?;
        let started = self.launch(spec, cli, program, &issued, options, &setting, resume, cols, rows);
        match started {
            Ok(session) => {
                *self.session.lock().unwrap() = Some(session);
                Ok(self.status())
            }
            Err(e) => {
                self.store.end_chats().await?;
                Err(e.context(format!("{} could not be started", spec.name)))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch(&self, spec: &CliSpec, cli: &str, program: PathBuf, issued: &IssuedToken, options: Vec<String>, setting: &skutrix_books_store::ProviderSetting, resume: bool, cols: u16, rows: u16) -> anyhow::Result<Arc<Session>> {
        let dir = &self.config.dir;
        std::fs::create_dir_all(dir)?;
        // The token itself is only in the program's environment, so nothing secret is left in the books folder.
        std::fs::write(dir.join("mcp.json"), mcp_config(&self.config.mcp_url, "${SKUTRIX_BOOKS_TOKEN}").to_string())?;
        std::fs::write(dir.join(&spec.guide_file), CHAT_GUIDE)?;
        std::fs::write(dir.join("settings.json"), CHAT_SETTINGS)?;

        let mut command = CommandBuilder::new(&program);
        if resume && self.mark(cli).is_file() && spec.dialect == Dialect::Codex {
            // A subcommand, which takes the same options after it.
            command.args(&spec.resume_args);
        }
        command.args(spec.chat_args.iter().map(|a| a.replace("{mcp_url}", &self.config.mcp_url)));
        if resume && self.mark(cli).is_file() && spec.dialect != Dialect::Codex {
            command.args(&spec.resume_args);
        }
        command.args(options);
        command.cwd(dir);
        for name in spec.withheld(setting.billing) {
            command.env_remove(name);
        }
        command.env(TOKEN_VAR, &issued.token);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");

        let pair = native_pty_system().openpty(size(cols, rows))?;
        let mut child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let session = Arc::new(Session {
            number: self.current().map_or(0, |s| s.number) + 1,
            cli: cli.into(),
            output: Default::default(),
            news: watch::channel(0).0,
            writer: Mutex::new(pair.master.take_writer()?),
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(child.clone_killer()),
            pid: child.process_id(),
        });

        let reading = session.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                reading.add(&buffer[..n]);
            }
        });
        let waiting = session.clone();
        let (store, token_id, runtime) = (self.store.clone(), issued.id, tokio::runtime::Handle::current());
        std::thread::spawn(move || {
            let _ = child.wait();
            // Its last words may still be on their way.
            std::thread::sleep(Duration::from_millis(200));
            waiting.end();
            // Its access ends with it, also when it ended by itself. Closing the app sees to this too.
            let _ = runtime.block_on(store.end_chat(token_id));
        });
        Ok(session)
    }

    /// The output from `from` on, as it comes.
    pub fn read(&self, from: u64) -> anyhow::Result<Reader> {
        let session = self.current().context("No chat was started.")?;
        Ok(Reader { news: session.news.subscribe(), at: from, session })
    }

    pub async fn write(&self, text: Vec<u8>) -> anyhow::Result<()> {
        let session = self.running()?;
        if text.contains(&b'\r') {
            // Something was said. One that ends right away, as when its folder is not trusted, is nothing to go on with.
            let (session, mark) = (session.clone(), self.mark(&session.cli));
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if !session.ended() {
                    let _ = tokio::fs::write(mark, "").await;
                }
            });
        }
        // A program that does not read its input would hold this up, so it is not done on the server's own threads.
        tokio::task::spawn_blocking(move || {
            let mut writer = session.writer.lock().unwrap();
            writer.write_all(&text)?;
            writer.flush()
        })
        .await??;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        match self.running()?.master.lock().unwrap().as_ref() {
            Some(master) => master.resize(size(cols, rows)),
            None => Ok(()),
        }
    }

    pub async fn stop(&self) -> anyhow::Result<ChatStatus> {
        let _turn = self.turn.lock().await;
        self.end_current().await?;
        Ok(self.status())
    }

    async fn end_current(&self) -> anyhow::Result<()> {
        if let Some(session) = self.current().filter(|s| !s.ended()) {
            crate::kill_process_tree(session.pid).await;
            let _ = session.killer.lock().unwrap().kill();
            let mut news = session.news.subscribe();
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                while !session.ended() && news.changed().await.is_ok() {}
            })
            .await;
        }
        self.store.end_chats().await?;
        Ok(())
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.clamp(20, 400), rows: rows.clamp(5, 200), pixel_width: 0, pixel_height: 0 }
}
