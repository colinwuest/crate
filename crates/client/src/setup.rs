//! What someone sees who installs or removes CRATE.

use crate::gui::{self, Stage};
use crate::install::{self, Places};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub fn uninstall(places: anyhow::Result<Places>, quiet: bool) -> ExitCode {
    if !quiet && !install::ask("Remove CRATE from this PC?\n\nYour settings are kept.") {
        return ExitCode::SUCCESS;
    }
    let result = places.and_then(|p| install::uninstall(&p));
    finish(quiet, result.map(|()| "CRATE has been removed."))
}

fn finish(quiet: bool, result: anyhow::Result<&str>) -> ExitCode {
    let failed = result.is_err();
    let text = result.map_or_else(|e| format!("That did not work: {e:#}"), str::to_owned);
    if !quiet {
        install::tell(&text);
    } else if failed {
        eprintln!("{text}");
    }
    ExitCode::from(u8::from(failed))
}

/// Installs without questions, then starts what was installed.
pub fn install(source: PathBuf, quiet: bool) -> tauri::Result<ExitCode> {
    let work = move || Places::usual().and_then(|p| install::install(&p, &source).map(|()| p.program()));
    if quiet {
        return Ok(finish(true, work().map(|_| "")));
    }
    let (done, result) = channel();
    std::thread::spawn(move || done.send(work()));
    gui::show(Box::new(Window::new(result)), options(), |_| {}).map(|()| ExitCode::SUCCESS)
}

pub fn options() -> gui::Options {
    // Not the one of the program, which starts while this ends.
    let folder = gui::folder().join("setup");
    gui::Options { size: (300.0, 320.0), smallest: None, place: None, theme: None, folder }
}

pub struct Window {
    result: Receiver<anyhow::Result<PathBuf>>,
    /// When it was first seen.
    since: Option<Instant>,
    error: Option<String>,
    done: bool,
}

impl Window {
    /// `result` brings the program to start, once it is installed.
    pub fn new(result: Receiver<anyhow::Result<PathBuf>>) -> Self {
        Self { result, since: None, error: None, done: false }
    }
}

impl Stage for Window {
    fn view(&mut self) -> Option<Value> {
        let since = self.since.get_or_insert_with(Instant::now);
        // Long enough to see what is going on.
        if self.error.is_none() && since.elapsed() > Duration::from_millis(1500) {
            let started = match self.result.try_recv() {
                Ok(result) => Some(result.and_then(|program| install::start(&program, &[]))),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("it stopped unexpectedly"))),
            };
            match started {
                Some(Ok(())) => self.done = true,
                Some(Err(e)) => self.error = Some(format!("Could not install: {e:#}")),
                None => {}
            }
        }
        (!self.done).then(|| json!({ "title": "CRATE Setup", "setup": { "error": self.error } }))
    }

    /// There is only one button.
    fn act(&mut self, action: Value) -> anyhow::Result<()> {
        self.done |= action == "close";
        Ok(())
    }
}
