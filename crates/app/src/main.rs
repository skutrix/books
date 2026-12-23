//! Desktop shell: starts the backend in-process, opens the UI window, and
//! keeps running in the tray so scheduled jobs and agent connections stay up.
//!
//! The UI reaches the backend only over its local HTTP API, never through
//! Tauri commands, so the backend can later run on its own unchanged.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod books;
mod update;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use skutrix_books_server::folder::{InUse, Install, Shell};
use skutrix_books_server::{port, start, Config, Running};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Runs something on the main thread, where system dialogs belong, and waits for it.
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&AppHandle) -> T + Send + 'static) -> Option<T> {
    let (send, receive) = std::sync::mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = send.send(f(&handle));
    })
    .ok()?;
    receive.recv().ok()
}

/// Opens a folder or a link the way the system does.
fn open_outside(what: &std::ffi::OsStr) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(what).spawn().map(|_| ())
}

/// Closes the books, and ends the chat's program with the app instead of leaving that to the system.
fn stop(app: &AppHandle) {
    tauri::async_runtime::block_on(app.state::<Running>().stop());
}

/// What the UI can ask of this app, through the backend.
struct Desktop(AppHandle);

impl Shell for Desktop {
    fn choose_folder(&self, title: &str, start: Option<&Path>) -> Option<PathBuf> {
        let (title, start) = (title.to_string(), start.map(Path::to_path_buf));
        on_main(&self.0, move |app| books::pick(app.get_webview_window("main").as_ref(), &title, start.as_deref()))?
    }

    fn choose_file(&self, title: &str, name: &str) -> Option<PathBuf> {
        let (title, name) = (title.to_string(), name.to_string());
        on_main(&self.0, move |app| books::pick_file(app.get_webview_window("main").as_ref(), &title, &name))?
    }

    fn open_other_books(&self) -> bool {
        let chosen = on_main(&self.0, |app| {
            let window = app.get_webview_window("main");
            if books::from_environment().is_some() {
                books::say(window.as_ref(), "The folder is set elsewhere", "The environment variable SKUTRIX_BOOKS_DATA_DIR names the books folder. Remove it to choose the folder here.");
                return false;
            }
            let Some(dir) = books::choose(window.as_ref(), false, None) else { return false };
            if let Err(e) = books::remember(app, &dir) {
                books::say(window.as_ref(), "The choice could not be saved", &e.to_string());
                return false;
            }
            true
        })
        .unwrap_or(false);
        if chosen {
            self.restart();
        }
        chosen
    }

    fn restart(&self) {
        let app = self.0.clone();
        std::thread::spawn(move || {
            // Long enough for the answer to reach the page.
            std::thread::sleep(Duration::from_millis(300));
            stop(&app);
            app.restart();
        });
    }

    fn call_owner(&self) {
        let app = self.0.clone();
        let _ = self.0.run_on_main_thread(move || {
            let Some(window) = app.get_webview_window("main") else { return };
            // Closed to the tray, the question would not be seen. Otherwise the window only asks to be looked at.
            if !window.is_visible().unwrap_or(true) {
                let _ = window.show();
            }
            if !window.is_focused().unwrap_or(false) {
                let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
            }
        });
    }

    fn reveal(&self, path: &Path) -> Result<(), String> {
        open_outside(path.as_os_str()).map_err(|e| format!("the folder could not be shown: {e}"))
    }

    fn licences(&self) -> Option<PathBuf> {
        // The folder, not the zip: a Mac would unpack that inside the app and break its signature.
        self.0.path().resource_dir().ok()
    }

    fn can_update(&self) -> bool {
        update::possible()
    }

    fn fetch_update(&self, manifest: &str, version: &str) -> Result<Install, String> {
        update::fetch(&self.0, manifest, version)
    }
}

fn config(app: &AppHandle, data_dir: PathBuf, port: u16) -> Config {
    let shell: Arc<dyn Shell> = Arc::new(Desktop(app.clone()));
    Config { data_dir, addr: SocketAddr::from(([127, 0, 0, 1], port)), web_dir: None, run_harness: true, secrets: None, connectors: None, vendor_feeds: None, mail: None, clis: None, shell: Some(shell), releases: None }
}

/// Starts the backend on the port chosen for these books, or on a free one if that is taken. The UI then says so.
async fn start_backend(app: &AppHandle, data_dir: PathBuf) -> anyhow::Result<Running> {
    let mut port = port::saved(&data_dir);
    let mut waited = 0;
    loop {
        match start(config(app, data_dir.clone(), port)).await {
            Ok(running) => return Ok(running),
            // Just after a restart, the app before this one may still be letting go of the books and the port.
            Err(err) if (err.is::<InUse>() && waited < 10) || (err.is::<port::Unavailable>() && waited < 3) => {
                waited += 1;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(err) if port != 0 && err.is::<port::Unavailable>() => {
                tracing::warn!(error = %err, "chosen port unavailable; assistants set up for it will not connect");
                port = 0;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Opens the books, asking for the folder when it is not known or does not open. `None` when the person quits instead.
fn open_books(app: &AppHandle) -> anyhow::Result<Option<Running>> {
    if let Some(dir) = books::from_environment() {
        return Ok(Some(tauri::async_runtime::block_on(start_backend(app, dir))?));
    }
    let mut next = books::remembered(app);
    let mut problem = None;
    // A remembered folder that is not there, on a drive that is not connected for instance, must not become new, empty books.
    if let Some(dir) = next.take_if(|dir| !dir.join("books.db").is_file()) {
        problem = Some(format!("There are no books at {} any more. If they are on another drive, connect it and start Skutrix Books again.", dir.display()));
    }
    loop {
        let dir = match next.take() {
            Some(dir) => dir,
            None => match books::ask_at_start(problem.as_deref()) {
                Some(dir) => dir,
                None => return Ok(None),
            },
        };
        match tauri::async_runtime::block_on(start_backend(app, dir.clone())) {
            Ok(running) => {
                books::remember(app, &dir)?;
                return Ok(Some(running));
            }
            Err(e) => problem = Some(format!("{}\n\n{e}", dir.display())),
        }
    }
}

/// `skutrix-books-app mcp <books folder>`: no window, only the bridge between a program such as Claude and the running app.
fn bridge(books: PathBuf) -> ! {
    let ended = tauri::async_runtime::block_on(skutrix_books_server::bridge::run(&books));
    if let Err(e) = &ended {
        eprintln!("{e}");
    }
    std::process::exit(ended.is_err() as i32)
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "mcp") {
        match args.next() {
            Some(books) => bridge(books.into()),
            None => {
                eprintln!("usage: skutrix-books-app mcp <books folder>");
                std::process::exit(2);
            }
        }
    }

    tracing_subscriber::fmt().with_env_filter(skutrix_books_server::log_filter(std::env::var("RUST_LOG").ok())).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main_window(app)))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let running = match open_books(app.handle()) {
                Ok(Some(running)) => running,
                Ok(None) => std::process::exit(0),
                Err(e) => {
                    books::say(None, "Skutrix Books could not start", &e.to_string());
                    std::process::exit(1);
                }
            };

            // Hand the UI its API address and token before any page script runs.
            let bootstrap = serde_json::json!({ "apiBase": format!("http://{}", running.addr), "token": running.ui_token });
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Skutrix Books")
                .inner_size(1280.0, 860.0)
                .min_inner_size(900.0, 600.0)
                .initialization_script(format!("window.__SKUTRIX_BOOKS__ = {bootstrap};"))
                .on_new_window(|url, _| {
                    // A link to a site opens in the owner's own browser; nothing else opens a window.
                    if matches!(url.scheme(), "https" | "http") {
                        // Explorer takes what follows a comma as an option of its own.
                        let _ = open_outside(std::ffi::OsStr::new(&url.as_str().replace(',', "%2C")));
                    }
                    tauri::webview::NewWindowResponse::Deny
                })
                .build()?;

            let open = MenuItem::with_id(app, "open", "Open Skutrix Books", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let mut tray = TrayIconBuilder::new().tooltip("Skutrix Books").menu(&menu).on_menu_event(|app, event| match event.id.as_ref() {
                "open" => show_main_window(app),
                "quit" => {
                    stop(app);
                    app.exit(0)
                }
                _ => {}
            });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            app.manage(running);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it; Quit in the tray menu exits.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to run Skutrix Books");
}
