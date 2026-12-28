//! Keeps the program up to date: downloads new versions while it runs, and puts them
//! in place at the next start or when the user says so.

use crate::install;
use crate::state::Shared;
use acre_update::{Source, Version, SETUP};
use anyhow::Result;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PREFIX: &str = "crate-update-";
const INTERVAL: Duration = Duration::from_secs(4 * 3600);

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Progress {
    #[default]
    Unknown,
    Latest,
    Downloading(Version),
    Ready(Version),
    Failed(String),
}

pub type Status = Arc<Mutex<Progress>>;

/// Looks for updates every few hours, for as long as the settings allow it.
pub fn start(state: Shared) -> Status {
    let status = Status::default();
    let shared = status.clone();
    // What is being worked on would replace itself with the last release.
    if cfg!(debug_assertions) {
        return status;
    }
    std::thread::spawn(move || {
        let Ok(program) = std::env::current_exe() else { return };
        // The program we replaced may still be closing.
        std::thread::sleep(Duration::from_secs(5));
        install::remove_leftovers(&program);
        let mut last: Option<Instant> = None;
        loop {
            if state.lock().config.automatic_updates && last.is_none_or(|t| t.elapsed() > INTERVAL) {
                last = Some(Instant::now());
                let result = fetch(&Source::default(), &program, Version::current(), &shared);
                *shared.lock() = result.unwrap_or_else(|e| Progress::Failed(format!("{e:#}")));
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    status
}

fn fetch(source: &Source, program: &Path, current: Version, status: &Status) -> Result<Progress> {
    let waiting = pending(program, current);
    let than = waiting.as_ref().map_or(current, |w| w.0);
    let newer = source.newer(than).and_then(|release| {
        let Some(release) = release else { return Ok(None) };
        let version = release.version()?;
        *status.lock() = Progress::Downloading(version);
        source.download(&release, SETUP, &program.with_file_name(format!("{PREFIX}{version}.exe")))?;
        Ok(Some(version))
    });
    match (newer, waiting) {
        (Ok(Some(version)), _) | (_, Some((version, _))) => Ok(Progress::Ready(version)),
        (newer, None) => newer.map(|_| Progress::Latest),
    }
}

/// The newest downloaded update, checked before it got its name. Clears away others.
fn pending(program: &Path, current: Version) -> Option<(Version, PathBuf)> {
    let mut found: Vec<(Version, PathBuf)> = std::fs::read_dir(program.parent()?)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            Some((Version::parse(name.strip_prefix(PREFIX)?.strip_suffix(".exe")?)?, e.path()))
        })
        .collect();
    found.sort();
    let best = found.pop_if(|(v, _)| *v > current);
    found.iter().for_each(|(_, path)| drop(std::fs::remove_file(path)));
    best
}

/// Puts a downloaded update in place. If there was one, the program to start is now a
/// newer version.
pub fn apply(program: &Path) -> Result<bool> {
    let Some((_, new)) = pending(program, Version::current()) else { return Ok(false) };
    install::replace(program, &new)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_download_wins() {
        let folder = std::env::temp_dir().join(format!("crate-pending-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(install::PROGRAM);
        let put = |name: &str| std::fs::write(folder.join(name), name).unwrap();
        let names = || {
            let mut names: Vec<_> =
                std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        put(install::PROGRAM);
        assert!(!apply(&program).unwrap());
        // One too old, one cut off, one superseded.
        for rest in ["0.0.1.exe", "999.1.0.part", "999.0.9.exe", "999.0.10.exe"] {
            put(&format!("{PREFIX}{rest}"));
        }
        assert!(apply(&program).unwrap());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "crate-update-999.0.10.exe");
        assert_eq!(names(), ["crate-update-999.1.0.part", install::PROGRAM]);
        assert!(!apply(&program).unwrap());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
