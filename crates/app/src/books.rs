//! Which folder the books are in: asked for the first time, remembered after
//! that, and changed from Settings.

use std::path::{Path, PathBuf};

use skutrix_books_server::backup::is_backup;
use skutrix_books_server::folder::synced_by;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewWindow};

/// Kept with the app's own settings, not with the books.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    books: Option<PathBuf>,
}

fn settings_file(app: &AppHandle) -> anyhow::Result<PathBuf> {
    Ok(app.path().app_config_dir()?.join("settings.json"))
}

/// The folder named by the environment, which goes before the remembered one.
pub fn from_environment() -> Option<PathBuf> {
    std::env::var_os("SKUTRIX_BOOKS_DATA_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// The folder opened last time. Before there was a choice, books were in the app's own data folder.
pub fn remembered(app: &AppHandle) -> Option<PathBuf> {
    let saved = settings_file(app).ok().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Remembered>(&b).ok()).and_then(|r| r.books);
    saved.or_else(|| app.path().app_data_dir().ok().filter(|dir| dir.join("books.db").is_file()))
}

pub fn remember(app: &AppHandle, dir: &Path) -> anyhow::Result<()> {
    let file = settings_file(app)?;
    std::fs::create_dir_all(file.parent().expect("the settings file has a folder"))?;
    std::fs::write(file, serde_json::to_vec_pretty(&Remembered { books: Some(dir.to_path_buf()) })?)?;
    Ok(())
}

fn message(window: Option<&WebviewWindow>, level: MessageLevel, title: &str, text: &str, buttons: MessageButtons) -> MessageDialogResult {
    let dialog = MessageDialog::new().set_level(level).set_title(title).set_description(text).set_buttons(buttons);
    match window {
        Some(window) => dialog.set_parent(window).show(),
        None => dialog.show(),
    }
}

/// Whether one of two buttons was the first. Systems without custom buttons answer in their own words.
fn agreed(result: MessageDialogResult, first: &str) -> bool {
    matches!(&result, MessageDialogResult::Custom(label) if label == first) || matches!(result, MessageDialogResult::Ok | MessageDialogResult::Yes)
}

pub fn say(window: Option<&WebviewWindow>, title: &str, text: &str) {
    message(window, MessageLevel::Warning, title, text, MessageButtons::Ok);
}

/// Asks before the app ends with something unsaved in its window.
pub fn quit_anyway(window: &WebviewWindow) -> bool {
    let buttons = MessageButtons::OkCancelCustom("Quit without saving".into(), "Go back".into());
    let text = "Something in the window is not saved. It is lost when you quit.";
    agreed(message(Some(window), MessageLevel::Warning, "Quit without saving?", text, buttons), "Quit without saving")
}

pub fn pick(window: Option<&WebviewWindow>, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = FileDialog::new().set_title(title);
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    if let Some(window) = window {
        dialog = dialog.set_parent(window);
    }
    dialog.pick_folder()
}

/// Asks where to save a file: a zip file or a PDF, by its name. The system starts in the folder used last and asks before replacing a file.
pub fn pick_file(window: Option<&WebviewWindow>, title: &str, name: &str) -> Option<PathBuf> {
    let (kind, extension) = if name.ends_with(".pdf") { ("PDF", "pdf") } else { ("Zip file", "zip") };
    let mut dialog = FileDialog::new().set_title(title).set_file_name(name).add_filter(kind, &[extension]);
    if let Some(window) = window {
        dialog = dialog.set_parent(window);
    }
    dialog.save_file()
}

/// Asks for a folder of books, and about anything unusual in the one chosen. `None` when nothing is chosen after all.
pub fn choose(window: Option<&WebviewWindow>, new: bool, start: Option<&Path>) -> Option<PathBuf> {
    let dir = pick(window, if new { "Choose a folder for the new books" } else { "Choose the folder that holds your books" }, start)?;
    let ask = |title: &str, text: &str, go: &str| {
        let buttons = MessageButtons::OkCancelCustom(go.into(), "Cancel".into());
        agreed(message(window, MessageLevel::Warning, title, text, buttons), go)
    };
    let has_books = dir.join("books.db").is_file();
    if is_backup(&dir)
        && !ask("This is a backup", "Changes made here would go into your backup copy. To restore, copy this folder somewhere else and open the copy.", "Open the backup itself")
    {
        return None;
    }
    if new && has_books && !ask("There are books here already", "This folder already holds books. They will be opened as they are.", "Open them") {
        return None;
    }
    if !new && !has_books && !ask("No books in this folder", &format!("There is no books.db in {}.\n\nStart new books there?", dir.display()), "Start new books here") {
        return None;
    }
    if let Some(service) = synced_by(&dir) {
        let text = format!(
            "{service} copies this folder while the books are in use, which can damage them.\n\nKeep the books in a folder on this computer, and set {service} as the backup folder under Settings, Books folder."
        );
        if !ask(&format!("This folder is in {service}"), &text, "Use it anyway") {
            return None;
        }
    }
    Some(dir)
}

const OPEN: &str = "Open existing books";
const NEW: &str = "Start new books";

/// Asks where the books are, until a folder is chosen or the person quits. `problem` says why the last one did not open.
pub fn ask_at_start(problem: Option<&str>) -> Option<PathBuf> {
    loop {
        let (level, title, text) = match problem {
            Some(problem) => (MessageLevel::Error, "Skutrix Books could not open the books", problem),
            None => (MessageLevel::Info, "Welcome to Skutrix Books", "Your books are kept in a folder on this computer.\n\nOpen a folder you already have, or start new books."),
        };
        let buttons = MessageButtons::YesNoCancelCustom(OPEN.into(), NEW.into(), "Quit".into());
        let new = match message(None, level, title, text, buttons) {
            MessageDialogResult::Yes => false,
            MessageDialogResult::No => true,
            MessageDialogResult::Custom(label) if label == OPEN => false,
            MessageDialogResult::Custom(label) if label == NEW => true,
            _ => return None,
        };
        if let Some(dir) = choose(None, new, None) {
            return Some(dir);
        }
    }
}
