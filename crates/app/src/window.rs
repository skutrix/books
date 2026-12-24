//! The app's one window. Closed, it is only out of sight at first. After a while in the tray it is let go, since the
//! browser that draws it takes far more memory than the rest of the app, and is made again when it is wanted.

use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::{books, on_main, open_outside, stop};

/// How long a closed window stays ready to come back at once, and how often one that had to stay is looked at again.
const KEPT: Duration = Duration::from_secs(60);
/// A page that has not answered by then will not.
const ANSWER: Duration = Duration::from_secs(2);

/// How to make the window again as it was.
pub struct Desk {
    /// Hands the UI its API address and token before any page script runs.
    script: String,
    /// Where the window was when it was let go. Locked while the window is made, shown or let go, so that these do not cross.
    left: Mutex<Option<Place>>,
}

struct Place {
    page: Option<String>,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    maximized: bool,
}

impl Desk {
    pub fn new(bootstrap: &serde_json::Value) -> Self {
        Desk { script: format!("window.__SKUTRIX_BOOKS__ = {bootstrap};"), left: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Place>> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Makes the window, out of sight. `page` is the address within the app, such as `/journal/7`.
fn make(app: &AppHandle, script: &str, page: Option<&str>) -> tauri::Result<WebviewWindow> {
    let address = page.map_or("index.html".into(), |page| format!("index.html#{page}"));
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App(address.into()))
        .title("Skutrix Books")
        .inner_size(1280.0, 860.0)
        .min_inner_size(900.0, 600.0)
        .visible(false)
        .initialization_script(script)
        .on_new_window(|url, _| {
            // A link to a site opens in the owner's own browser; nothing else opens a window.
            if matches!(url.scheme(), "https" | "http") {
                // Explorer takes what follows a comma as an option of its own.
                let _ = open_outside(std::ffi::OsStr::new(&url.as_str().replace(',', "%2C")));
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .build()
}

/// The first window, when the app starts.
pub fn start(app: &AppHandle) -> tauri::Result<()> {
    make(app, &app.state::<Desk>().script, None)?.show()
}

/// Puts the window back where it was, unless that screen is gone.
fn put_back(window: &WebviewWindow, place: &Place) -> tauri::Result<()> {
    let (x, y) = (place.position.x + place.size.width as i32 / 2, place.position.y);
    let on_a_screen = window.available_monitors()?.iter().any(|m| {
        let (at, size) = (m.position(), m.size());
        (at.x..at.x + size.width as i32).contains(&x) && (at.y - 20..at.y + size.height as i32 - 40).contains(&y)
    });
    if place.maximized {
        window.maximize()?;
    } else if on_a_screen {
        window.set_position(place.position)?;
        window.set_size(place.size)?;
    }
    Ok(())
}

/// Brings the window into view, made again if it was let go, and then on `page` if one is given. Not for the main
/// thread, which has to make the window meanwhile.
fn open(app: &AppHandle, page: Option<&str>) -> tauri::Result<WebviewWindow> {
    let desk = app.state::<Desk>();
    let mut left = desk.lock();
    if let Some(window) = app.get_webview_window("main") {
        if !window.is_visible().unwrap_or(false) {
            window.show()?;
        }
        return Ok(window);
    }
    let window = make(app, &desk.script, page.or(left.as_ref().and_then(|p| p.page.as_deref())))?;
    if let Some(place) = left.take() {
        if let Err(e) = put_back(&window, &place) {
            tracing::warn!(error = %e, "the window is not where it was");
        }
    }
    window.show()?;
    Ok(window)
}

/// Opens the window in the background and hands it over.
fn opened(app: &AppHandle, page: Option<String>, then: impl FnOnce(WebviewWindow) + Send + 'static) {
    let app = app.clone();
    std::thread::spawn(move || match open(&app, page.as_deref()) {
        Ok(window) => then(window),
        Err(e) => tracing::error!(error = %e, "the window could not be opened"),
    });
}

fn to_front(window: &WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// The owner wants the window.
pub fn show(app: &AppHandle) {
    opened(app, None, |window| to_front(&window));
}

/// An assistant waits for the owner, who may be in another program. A window in view only asks to be looked at.
pub fn call(app: &AppHandle, page: Option<&str>) {
    opened(app, page.map(String::from), |window| {
        if !window.is_focused().unwrap_or(false) {
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    });
}

/// Whether the page holds something typed and not saved, or is still saving. `None` when it does not say.
fn unsaved(window: &WebviewWindow) -> Option<bool> {
    let (send, receive) = mpsc::channel();
    window
        .eval_with_callback("window.__SKUTRIX_BOOKS_UNSAVED__?.() ?? null", move |answer| {
            let _ = send.send(answer);
        })
        .ok()?;
    receive.recv_timeout(ANSWER).ok()?.parse().ok()
}

/// Lets go of a window that has been closed for a while. One with something unsaved in it stays, so nothing typed is lost.
pub fn closed(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(KEPT);
        let desk = app.state::<Desk>();
        let mut left = desk.lock();
        let Some(window) = app.get_webview_window("main") else { return };
        if window.is_visible().unwrap_or(true) {
            return;
        }
        if unsaved(&window) != Some(false) {
            continue;
        }
        let place = || -> tauri::Result<Place> {
            let page = window.url()?.fragment().map(String::from);
            Ok(Place { page, position: window.outer_position()?, size: window.inner_size()?, maximized: window.is_maximized()? })
        };
        *left = place().ok();
        if let Err(e) = window.destroy() {
            tracing::warn!(error = %e, "the closed window was not let go");
            return;
        }
        // Gone a moment later. Until then a new one could not be made.
        for _ in 0..100 {
            if app.get_webview_window("main").is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return;
    });
}

/// Ends the app. When something typed would be lost, shows it and asks first.
pub fn quit(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if app.get_webview_window("main").is_some_and(|window| unsaved(&window) == Some(true)) {
            if let Ok(window) = open(&app, None) {
                to_front(&window);
                if on_main(&app, move |_| books::quit_anyway(&window)) == Some(false) {
                    return;
                }
            }
        }
        stop(&app);
        app.exit(0);
    });
}
