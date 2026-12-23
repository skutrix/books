//! Replaces the app with a newer version. Which one, and whether to look at all, is decided by the server.

use std::time::Duration;

use skutrix_books_server::folder::Install;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error, UpdaterExt};

use crate::{books, on_main, stop};

/// Whether this copy can be replaced from inside. On Linux only an AppImage can; a package belongs to the system.
pub fn possible() -> bool {
    !tauri::is_dev() && (!cfg!(target_os = "linux") || std::env::var_os("APPIMAGE").is_some())
}

fn said(e: Error) -> String {
    match e {
        Error::Minisign(_) | Error::SignatureUtf8(_) | Error::Base64(_) | Error::MissingSignedVersion | Error::SignedVersionMismatch { .. } => "The download is not signed by the maker of Skutrix Books, so it was not installed.".into(),
        Error::Reqwest(_) | Error::Network(_) | Error::ReleaseNotFound => "The new version could not be downloaded. Check the internet connection and try again.".into(),
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "The new version is not available for this kind of computer.".into(),
        other => format!("The new version could not be installed: {other}"),
    }
}

/// Downloads the version `manifest` describes and checks its signature, which also names the version.
pub fn fetch(app: &AppHandle, manifest: &str, version: &str) -> Result<Install, String> {
    let manifest = manifest.parse().map_err(|_| "The new version has no address to download it from.".to_string())?;
    let closing = app.clone();
    let updater = app.updater_builder().endpoints(vec![manifest]).map_err(said)?.timeout(Duration::from_secs(15 * 60)).on_before_exit(move || stop(&closing)).build().map_err(said)?;
    let (update, bytes) = tauri::async_runtime::block_on(async {
        let update = updater.check().await.map_err(said)?.filter(|u| u.version == version).ok_or("The new version is not ready to download yet. Try again later.")?;
        let bytes = update.download(|_, _| {}, || {}).await.map_err(said)?;
        Ok::<_, String>((update, bytes))
    })?;
    let app = app.clone();
    Ok(Box::new(move || {
        std::thread::spawn(move || {
            // Long enough for the answer to reach the page.
            std::thread::sleep(Duration::from_millis(300));
            // On Windows this ends the app, and the installer starts it again.
            let failed = update.install(bytes).err().map(said);
            if let Some(why) = &failed {
                let why = why.clone();
                on_main(&app, move |app| books::say(app.get_webview_window("main").as_ref(), "Skutrix Books was not updated", &why));
            }
            // On Windows the books are closed by the time the installer could fail.
            if failed.is_none() || cfg!(windows) {
                if !cfg!(windows) {
                    stop(&app);
                }
                app.restart();
            }
        });
    }))
}
