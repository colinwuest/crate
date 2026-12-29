//! Operates the real page in a real window, the way the tools for web pages do: with the
//! pointer and the keyboard, but without anybody's own.

use acre_client::gui::{self, Options, Stage};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{PhysicalPosition, WebviewWindow};
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};

/// A folder for what each page has run of its programs; tools/coverage.py reads it.
const COVERAGE: &str = "CRATE_PAGE_COVERAGE";

pub struct Page {
    pub window: WebviewWindow,
    thread: Option<JoinHandle<()>>,
}

#[allow(dead_code)] // Not everybody who shows a page does all of this with it.
impl Page {
    /// Where nobody sees it, as large as wanted.
    pub fn open(stage: Box<dyn Stage>, mut options: Options, (width, height): (u32, u32)) -> Self {
        // One that is ending is no good start for the next, so they share nothing.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        options.folder.push(COUNT.fetch_add(1, Ordering::Relaxed).to_string());
        let (ready, window) = channel();
        let thread = std::thread::spawn(move || {
            let away = move |window: &WebviewWindow| {
                if window.is_maximized().unwrap() {
                    window.unmaximize().unwrap();
                }
                window.set_position(PhysicalPosition::new(-30_000, -30_000)).unwrap();
                window.set_skip_taskbar(true).unwrap();
                window.set_focusable(false).unwrap();
                // Otherwise the program shows it itself and puts it in front, and it gets what
                // somebody is typing elsewhere on this PC.
                let _ = unsafe { ShowWindow(window.hwnd().unwrap(), SW_SHOWNOACTIVATE) };
                ready.send(window.clone()).unwrap();
            };
            gui::show(stage, options, away).unwrap();
        });
        let page = Self { window: window.recv_timeout(Duration::from_secs(20)).unwrap(), thread: Some(thread) };
        page.wait();
        page.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }));
        page.resize(width, height);
        if std::env::var_os(COVERAGE).is_some() {
            page.call("Profiler.enable", json!({}));
            page.call("Profiler.startPreciseCoverage", json!({ "callCount": true, "detailed": true }));
            // From its first line on.
            page.reload();
        }
        page
    }

    pub fn reload(&self) {
        self.ask("window.old = true");
        self.call("Page.reload", json!({}));
        self.wait();
    }

    /// Until there is something on it. Before that, it may lose a question without an answer.
    fn wait(&self) {
        let there = "location.host == 'tauri.localhost' && !window.old && document.body?.childElementCount > 0";
        let start = Instant::now();
        loop {
            let answer = self.send("Runtime.evaluate", json!({ "expression": there }), Duration::from_secs(1));
            if answer.is_ok_and(|a| a.is_some_and(|a| a["result"]["value"] == true)) {
                self.ask("window.failures = []; addEventListener('error', (e) => failures.push(e.message)); 0");
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "the page stays empty");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn resize(&self, width: u32, height: u32) {
        let size = json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false });
        self.call("Emulation.setDeviceMetricsOverride", size);
    }

    pub fn call(&self, method: &str, parameters: Value) -> Value {
        self.try_call(method, parameters).expect(method)
    }

    /// What screen readers know of the page. WebView2 now and then forgets to answer this
    /// one, so it is asked again.
    pub fn accessible(&self) -> Value {
        const METHOD: &str = "Accessibility.getFullAXTree";
        let once = |_| self.send(METHOD, json!({}), Duration::from_secs(3)).ok();
        (0..4).find_map(once).expect("an answer").expect(METHOD)
    }

    /// Nothing if it cannot be done, as with something that is no longer there.
    pub fn try_call(&self, method: &str, parameters: Value) -> Option<Value> {
        self.send(method, parameters, Duration::from_secs(10)).expect(method)
    }

    fn send(&self, method: &str, parameters: Value, limit: Duration) -> Result<Option<Value>, RecvTimeoutError> {
        let (done, result) = channel();
        let (method_, parameters) = (HSTRING::from(method), HSTRING::from(parameters.to_string()));
        self.window
            .with_webview(move |view| unsafe {
                let handler = Box::new(move |error: windows::core::Result<()>, text: String| {
                    let _ = done.send(error.map(|()| text));
                    Ok(())
                });
                let handler = CallDevToolsProtocolMethodCompletedHandler::create(handler);
                view.controller()
                    .CoreWebView2()
                    .unwrap()
                    .CallDevToolsProtocolMethod(&method_, &parameters, &handler)
                    .unwrap();
            })
            .unwrap();
        let answer = result.recv_timeout(limit)?;
        Ok(answer.ok().map(|text| serde_json::from_str(&text).unwrap()))
    }

    /// Whether its window has been closed.
    pub fn ended(&self) -> bool {
        self.thread.as_ref().unwrap().is_finished()
    }

    /// The value of an expression in the page.
    pub fn ask(&self, expression: &str) -> Value {
        let what =
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true, "userGesture": true });
        let answer = self.call("Runtime.evaluate", what);
        assert!(answer["exceptionDetails"].is_null(), "{expression}: {answer:#}");
        answer["result"]["value"].clone()
    }

    pub fn picture(&self) -> Vec<u8> {
        let answer = self.call("Page.captureScreenshot", json!({ "format": "png" }));
        let text = answer["data"].as_str().unwrap();
        let digit = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let digits: Vec<u8> = text.bytes().filter(|c| *c != b'=').map(digit).collect();
        let three = |four: &[u8]| {
            let bits = four.iter().fold(0u32, |bits, d| bits << 6 | *d as u32) << (6 * (4 - four.len()));
            bits.to_be_bytes()[1..four.len()].to_vec()
        };
        digits.chunks(4).flat_map(three).collect()
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if let Some(folder) = std::env::var_os(COVERAGE).filter(|_| !self.ended()) {
            if let Some(run) = self.try_call("Profiler.takePreciseCoverage", json!({})) {
                static COUNT: AtomicU32 = AtomicU32::new(0);
                let name = format!("{}-{}.json", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(PathBuf::from(folder).join(name), run.to_string()).unwrap();
            }
        }
        // What goes wrong in there leaves half of a page behind, which not every test would see.
        let failures = (!self.ended() && !std::thread::panicking())
            // It may be closing right now.
            .then(|| self.send("Runtime.evaluate", json!({ "expression": "failures.join()" }), Duration::from_secs(5)))
            .and_then(|answer| answer.ok()?)
            .map(|a| a["result"]["value"].as_str().unwrap_or_default().to_owned());
        // It may have closed itself.
        let _ = self.window.close();
        let ended = self.thread.take().unwrap().join();
        assert!(ended.is_ok() || std::thread::panicking());
        assert_eq!(failures.unwrap_or_default(), "", "in the page");
    }
}
