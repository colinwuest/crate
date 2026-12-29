//! Shows a page of `ui` in a window. The page asks what there is to see and says what
//! has been clicked; what that means is decided by a `Stage`.

use crate::country;
use parking_lot::Mutex;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::ipc::Response;
use tauri::utils::config::Color;
use tauri::{AppHandle, State, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::Notify;

pub trait Stage: Send {
    /// What there is to see, with the `title` of the window. Nothing: time to close.
    fn view(&mut self) -> Option<Value>;
    /// What somebody has done.
    fn act(&mut self, action: Value) -> anyhow::Result<()>;
    /// Until the next look at what has changed.
    fn pause(&self) -> Duration {
        Duration::from_millis(100)
    }
}

pub struct Options {
    pub size: (f64, f64),
    /// None: it stays as it is, without a frame.
    pub smallest: Option<(f64, f64)>,
    /// None: as Windows has it.
    pub theme: Option<Theme>,
    /// Where WebView2 keeps its files.
    pub folder: PathBuf,
}

struct Screen {
    /// And how many actions it has seen.
    stage: Mutex<(Option<Box<dyn Stage>>, u64)>,
    last: Mutex<Last>,
    acted: Notify,
}

/// The last view.
#[derive(Default)]
struct Last {
    text: String,
    title: String,
    /// Counts up from 1. Each page says which one it knows, as there may be more than one: the
    /// questions of a page that is gone still get their answers.
    number: u64,
}

enum Seen {
    New(String),
    /// Look again after this long.
    Same(Duration),
    Over,
}

impl Screen {
    fn look(&self, known: u64, title: impl FnOnce(&str)) -> Seen {
        let mut stage = self.stage.lock();
        let seen = stage.0.as_mut().and_then(|s| Some((s.view()?, s.pause())));
        let Some((mut view, pause)) = seen else { return Seen::Over };
        // So that the page can tell what is older than its last action.
        view["actions"] = stage.1.into();
        let mut last = self.last.lock();
        drop(stage);
        let text = view.to_string();
        if text != last.text {
            let new = view["title"].as_str().unwrap_or("CRATE");
            if new != last.title {
                title(new);
            }
            *last = Last { text, title: new.to_owned(), number: last.number + 1 };
        }
        if known == last.number {
            return Seen::Same(pause);
        }
        view["number"] = last.number.into();
        Seen::New(view.to_string())
    }
}

/// Comes back once there is something else to see than the view with the number `known`, which
/// is 0 for a page that knows nothing yet.
#[tauri::command]
async fn look(window: WebviewWindow, screen: State<'_, Arc<Screen>>, known: u64) -> Result<Response, String> {
    if known > 0 && !window.is_visible().unwrap_or(true) {
        // Only now is there something in it.
        let _ = window.show();
        let _ = window.set_focus();
    }
    loop {
        match screen.look(known, |title| drop(window.set_title(title))) {
            Seen::New(text) => return Ok(Response::new(text)),
            Seen::Same(pause) => drop(tokio::time::timeout(pause, screen.acted.notified()).await),
            Seen::Over => {
                // Not `exit`: that ends the program on the spot if the window is gone already.
                let _ = window.destroy();
                return Err("closing".into());
            }
        }
    }
}

#[tauri::command]
async fn act(screen: State<'_, Arc<Screen>>, action: Value) -> Result<(), String> {
    let on = Arc::clone(&screen);
    // This may have to wait, such as for a connection to end, which is not allowed right here.
    let work = move || {
        let mut stage = on.stage.lock();
        stage.1 += 1;
        stage.0.as_mut().map_or(Ok(()), |stage| stage.act(action))
    };
    let result = tauri::async_runtime::spawn_blocking(work).await;
    screen.acted.notify_one();
    result.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

/// Codes and names, in the order of the pictures.
#[tauri::command]
fn countries() -> Vec<(&'static str, &'static str)> {
    country::all().collect()
}

/// Shows `stage` until its window is closed. `ready` gets the window before anything is in it.
pub fn show(stage: Box<dyn Stage>, options: Options, ready: impl FnOnce(&WebviewWindow)) -> tauri::Result<()> {
    let screen = Screen { stage: Mutex::new((Some(stage), 0)), last: Default::default(), acted: Notify::new() };
    let screen = Arc::new(screen);
    let app = tauri::Builder::default()
        .any_thread()
        .manage(screen.clone())
        .invoke_handler(tauri::generate_handler![look, act, countries])
        .build(tauri::generate_context!())?;
    let window = window(app.handle(), options)?;
    ready(&window);
    app.run_return(|_, _| {});
    // Says goodbye to the server, which must not wait for whoever else holds on to it.
    drop(screen.stage.lock().0.take());
    Ok(())
}

fn window(app: &AppHandle, options: Options) -> tauri::Result<WebviewWindow> {
    let (width, height) = options.size;
    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title("CRATE")
        .inner_size(width, height)
        .theme(options.theme)
        .data_directory(options.folder)
        // Until the page is there.
        .visible(false)
        .background_color(Color(24, 32, 35, 255))
        // The page is all there is.
        .on_navigation(|url| url.host_str() == Some("tauri.localhost"))
        .general_autofill_enabled(false);
    match options.smallest {
        Some((width, height)) => window.min_inner_size(width, height),
        None => window.decorations(false).shadow(true).resizable(false).center(),
    }
    .build()
}

/// For what WebView2 keeps of each window, which is of no use to anybody.
pub fn folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("crate-voice")
}

/// Whether Windows has what the window needs. Only very old ones do not.
pub fn possible() -> bool {
    tauri::webview_version().is_ok()
}
