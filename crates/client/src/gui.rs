//! Shows a page of `ui` in a window. The page asks what there is to see and says what
//! has been clicked; what that means is decided by a `Stage`.

use crate::country;
use crate::transfer::Picture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::ipc::Response;
use tauri::utils::config::Color;
use tauri::{
    AppHandle, DragDropEvent, LogicalSize, Monitor, PhysicalPosition, State, Theme, UserAttentionType, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tokio::sync::Notify;

pub trait Stage: Send {
    /// What there is to see, with the `title` of the window. Its button in the taskbar
    /// flashes whenever `calls` goes up. It is wider while it is to be `wide`. Nothing: time
    /// to close.
    fn view(&mut self) -> Option<Value>;
    /// What somebody has done.
    fn act(&mut self, action: Value) -> anyhow::Result<()>;
    /// Until the next look at what has changed.
    fn pause(&self) -> Duration {
        Duration::from_millis(100)
    }
    /// What is too much to be in every view. The page asks for it when the view says so.
    fn more(&mut self) -> Value {
        Value::Null
    }
    /// Finds a picture the page wants to show, by its number.
    fn picture(&mut self, _: u64, show: Box<dyn FnOnce(Picture) + Send>) {
        show(None);
    }
    /// Files have been dropped on the window.
    fn dropped(&mut self, _: Vec<PathBuf>) {}
    /// The window is about to close, and this is where it was.
    fn leave(&mut self, _: Place) {}
}

/// Of a window on the screen.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
    /// How much wider it is when it is to be wide, which is not in `width`.
    #[serde(default)]
    pub beside: Option<f64>,
}

/// How much wider windows get, unless somebody has chosen otherwise by dragging their edge,
/// and the least that makes sense.
const BESIDE: (f64, f64) = (480.0, 430.0);

/// How a window was before it was made wide.
#[derive(Clone, Copy)]
struct Narrow {
    width: f64,
    /// From where to where it had to move to stay on the screen.
    moved: Option<(i32, i32)>,
}

impl Place {
    /// Whether enough of its upper edge is on one of these screens to get hold of it. Each
    /// is given by its left, upper, right and lower edge.
    fn is_on(&self, screens: impl IntoIterator<Item = [i32; 4]>) -> bool {
        let (x, y) = (self.x.saturating_add(60), self.y.saturating_add(15));
        screens
            .into_iter()
            .any(|[left, top, right, bottom]| (left..right - 60).contains(&x) && (top..bottom).contains(&y))
    }
}

fn edges(m: &Monitor) -> [i32; 4] {
    let (at, size) = (m.position(), m.size());
    [at.x, at.y, at.x + size.width as i32, at.y + size.height as i32]
}

pub struct Options {
    pub size: (f64, f64),
    /// None: it stays as it is, without a frame.
    pub smallest: Option<(f64, f64)>,
    /// Where it was the last time, which decides its size as well.
    pub place: Option<Place>,
    /// None: as Windows has it.
    pub theme: Option<Theme>,
    /// Where WebView2 keeps its files.
    pub folder: PathBuf,
}

struct Screen {
    /// And how many actions it has seen.
    stage: Mutex<(Option<Box<dyn Stage>>, u64)>,
    last: Mutex<Last>,
    room: Mutex<Room>,
    /// Held by whoever is changing the size.
    fitting: Mutex<()>,
    acted: Notify,
}

#[derive(Clone, Copy, Default)]
struct Room {
    /// Whether there should be more.
    wide: bool,
    /// If there is.
    narrow: Option<Narrow>,
    beside: Option<f64>,
}

impl Room {
    /// Where the window is without what it is wider now.
    fn narrow(&self, mut place: Place) -> Place {
        place.beside = self.beside;
        if let Some(narrow) = self.narrow.filter(|_| !place.maximized) {
            let more = place.width - narrow.width;
            place.beside = Some(more).filter(|m| *m >= BESIDE.1).or(self.beside);
            // Somebody may have made it even smaller, or moved it.
            place.width = place.width.min(narrow.width);
            place.x = narrow.moved.filter(|m| m.1 == place.x).map_or(place.x, |m| m.0);
        }
        place
    }
}

/// The last view.
#[derive(Default)]
struct Last {
    text: String,
    title: String,
    calls: u64,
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
    fn look(&self, known: u64, title: impl FnOnce(&str), call: impl FnOnce()) -> Seen {
        let mut stage = self.stage.lock();
        let seen = stage.0.as_mut().and_then(|s| Some((s.view()?, s.pause())));
        let Some((mut view, pause)) = seen else { return Seen::Over };
        // So that the page can tell what is older than its last action.
        view["actions"] = stage.1.into();
        let mut last = self.last.lock();
        drop(stage);
        self.room.lock().wide = view["wide"] == true;
        let text = view.to_string();
        if text != last.text {
            let new = view["title"].as_str().unwrap_or("CRATE");
            if new != last.title {
                title(new);
            }
            let calls = view["calls"].as_u64().unwrap_or(0);
            if calls > last.calls {
                call();
            }
            *last = Last { text, title: new.to_owned(), calls, number: last.number + 1 };
        }
        if known == last.number {
            return Seen::Same(pause);
        }
        view["number"] = last.number.into();
        Seen::New(view.to_string())
    }

    /// Makes the window wider or narrower, if that is due. Nothing is locked meanwhile that the
    /// thread of the window could be waiting for, as it has to answer.
    fn fit(&self, window: &WebviewWindow) -> tauri::Result<()> {
        let Some(_only_one) = self.fitting.try_lock() else { return Ok(()) };
        let mut room = *self.room.lock();
        // A maximized one has to wait until it is not.
        if room.wide == room.narrow.is_some() || window.is_maximized()? || window.is_minimized()? {
            return Ok(());
        }
        let (at, outer, inner) = (window.outer_position()?, window.outer_size()?, window.inner_size()?);
        let scale = window.scale_factor()?;
        let size = inner.to_logical::<f64>(scale);
        let (width, height) = (size.width, size.height);
        let place = Place { x: at.x, y: at.y, width, height, maximized: false, beside: None };
        let (width, x) = if room.narrow.is_some() {
            let place = room.narrow(place);
            (room.narrow, room.beside) = (None, place.beside);
            (place.width, place.x)
        } else {
            let frame = outer.width.saturating_sub(inner.width);
            let more = (room.beside.unwrap_or(BESIDE.0) * scale) as u32;
            let screen = window.current_monitor()?.map(|m| *m.work_area());
            let (wider, x) = screen.map_or((outer.width + more, at.x), |s| {
                let wider = (outer.width + more).min(s.size.width).max(outer.width);
                let last = s.position.x + s.size.width as i32 - wider as i32;
                (wider, at.x.min(last))
            });
            room.narrow = Some(Narrow { width: size.width, moved: (x != at.x).then_some((at.x, x)) });
            (f64::from(wider - frame) / scale, x)
        };
        if x != at.x {
            window.set_position(PhysicalPosition::new(x, at.y))?;
        }
        window.set_size(LogicalSize::new(width, size.height))?;
        let mut now = self.room.lock();
        (now.narrow, now.beside) = (room.narrow, room.beside);
        Ok(())
    }

    fn leave(&self, window: &WebviewWindow) {
        let place = || {
            let (at, size) = (window.outer_position()?, window.inner_size()?.to_logical::<f64>(window.scale_factor()?));
            let (width, height, maximized) = (size.width, size.height, window.is_maximized()?);
            let place = Place { x: at.x, y: at.y, width, height, maximized, beside: None };
            let place = self.room.lock().narrow(place);
            // While it is minimized it is nowhere.
            Ok::<_, tauri::Error>(Some(place).filter(|p| p.is_on(screens(window))))
        };
        if let (Ok(Some(place)), Some(stage)) = (place(), &mut self.stage.lock().0) {
            stage.leave(place);
        }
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
    // Does nothing if the window is in front.
    let call = || drop(window.request_user_attention(Some(UserAttentionType::Informational)));
    loop {
        let seen = screen.look(known, |title| drop(window.set_title(title)), call);
        if !matches!(seen, Seen::Over) {
            let _ = screen.fit(&window);
        }
        match seen {
            Seen::New(text) => return Ok(Response::new(text)),
            Seen::Same(pause) => drop(tokio::time::timeout(pause, screen.acted.notified()).await),
            Seen::Over => {
                screen.leave(&window);
                // Not `exit`: that ends the program on the spot if the window is gone already.
                let _ = window.destroy();
                return Err("closing".into());
            }
        }
    }
}

#[tauri::command]
async fn more(screen: State<'_, Arc<Screen>>) -> Result<Response, ()> {
    let more = screen.stage.lock().0.as_mut().map_or(Value::Null, |s| s.more());
    Ok(Response::new(more.to_string()))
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

/// What the page gets for `http://picture.localhost/<number>`.
fn respond(found: Picture) -> tauri::http::Response<Vec<u8>> {
    let (status, kind, data) = found.map_or((404, "text/plain", Vec::new()), |(k, d)| (200, k, d.to_vec()));
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", kind)
        .header("X-Content-Type-Options", "nosniff")
        // Nothing of it stays on the disk.
        .header("Cache-Control", "no-store")
        .body(data)
        .expect("nothing in it can fail")
}

/// Codes and names, in the order of the pictures.
#[tauri::command]
fn countries() -> Vec<(&'static str, &'static str)> {
    country::all().collect()
}

/// Shows `stage` until its window is closed. `ready` gets the window before anything is in it.
pub fn show(stage: Box<dyn Stage>, options: Options, ready: impl FnOnce(&WebviewWindow)) -> tauri::Result<()> {
    let screen = Screen {
        stage: Mutex::new((Some(stage), 0)),
        last: Default::default(),
        room: Mutex::new(Room { beside: options.place.and_then(|p| p.beside), ..Room::default() }),
        fitting: Mutex::default(),
        acted: Notify::new(),
    };
    let screen = Arc::new(screen);
    let pictures = screen.clone();
    let app = tauri::Builder::default()
        .any_thread()
        .register_asynchronous_uri_scheme_protocol("picture", move |_, request, responder| {
            let (id, screen) = (request.uri().path().trim_matches('/').parse(), pictures.clone());
            // Not here, where the window is drawn: others may have the stage right now.
            std::thread::spawn(move || {
                let show: Box<dyn FnOnce(Picture) + Send> = Box::new(|found| responder.respond(respond(found)));
                match (id, &mut screen.stage.lock().0) {
                    (Ok(id), Some(stage)) => stage.picture(id, show),
                    _ => show(None),
                }
            });
        })
        .manage(screen.clone())
        .invoke_handler(tauri::generate_handler![look, act, more, countries])
        .build(tauri::generate_context!())?;
    let window = window(app.handle(), options)?;
    let (closing, on) = (window.clone(), screen.clone());
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { .. } => on.leave(&closing),
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
            let (paths, on) = (paths.clone(), on.clone());
            std::thread::spawn(move || on.stage.lock().0.iter_mut().for_each(|s| s.dropped(paths.clone())));
        }
        _ => {}
    });
    ready(&window);
    app.run_return(|_, _| {});
    // Says goodbye to the server, which must not wait for whoever else holds on to it.
    drop(screen.stage.lock().0.take());
    Ok(())
}

fn screens(window: &WebviewWindow) -> Vec<[i32; 4]> {
    window.available_monitors().unwrap_or_default().iter().map(edges).collect()
}

fn window(app: &AppHandle, options: Options) -> tauri::Result<WebviewWindow> {
    let (width, height) = options.place.map_or(options.size, |p| (p.width, p.height));
    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title("CRATE")
        .inner_size(width, height)
        .theme(options.theme)
        .data_directory(options.folder)
        // Until the page is there.
        .visible(false)
        // Not before there is something to see, either.
        .focused(false)
        .background_color(Color(24, 32, 35, 255))
        // The page is all there is.
        .on_navigation(|url| url.host_str() == Some("tauri.localhost"))
        .general_autofill_enabled(false);
    let window = match options.smallest {
        Some((width, height)) => window.min_inner_size(width, height),
        None => window.decorations(false).shadow(true).resizable(false).center(),
    }
    .build()?;
    if let Some(place) = options.place.filter(|p| p.maximized || p.is_on(screens(&window))) {
        window.set_position(PhysicalPosition::new(place.x, place.y))?;
        if place.maximized {
            window.maximize()?;
        }
    }
    Ok(window)
}

/// For what WebView2 keeps of each window, which is of no use to anybody.
pub fn folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("crate-voice")
}

/// Whether Windows has what the window needs. Only very old ones do not.
pub fn possible() -> bool {
    tauri::webview_version().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_remembered_is_the_window_without_the_chat() {
        let narrow = |width, moved, beside, x, now, maximized| {
            let room = Room { wide: true, narrow: Some(Narrow { width, moved }), beside };
            let place = room.narrow(Place { x, y: 7, width: now, height: 640.0, maximized, beside: None });
            (place.x, place.width, place.beside)
        };
        assert_eq!(narrow(420.0, None, None, 5, 1000.0, false), (5, 420.0, Some(580.0)));
        assert_eq!(narrow(420.0, Some((90, 5)), None, 5, 900.0, false), (90, 420.0, Some(480.0)));
        assert_eq!(narrow(420.0, Some((90, 5)), None, 6, 900.0, false), (6, 420.0, Some(480.0)), "moved since");
        assert_eq!(narrow(420.0, None, Some(600.0), 5, 380.0, false), (5, 380.0, Some(600.0)), "smaller since");
        assert_eq!(narrow(420.0, None, Some(600.0), 0, 1900.0, true), (0, 1900.0, Some(600.0)));
    }

    #[test]
    fn a_window_does_not_open_where_nobody_sees_it() {
        let screens = [[0, 0, 1920, 1080], [-1280, 100, 0, 900]];
        let there = |x, y| Place { x, y, width: 420.0, height: 640.0, maximized: false, beside: None }.is_on(screens);
        assert!(there(0, 0) && there(-8, -8) && there(1500, 900) && there(-1280, 100));
        assert!(!there(-1280, 0) && !there(1900, 50) && !there(100, 1080) && !there(-32_000, -32_000));
        assert!(!there(i32::MAX, i32::MAX) && !there(i32::MIN, i32::MIN));
    }
}
