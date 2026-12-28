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
/// Tests cannot wait that long.
const PAUSE: Duration = Duration::from_millis(if cfg!(debug_assertions) { 100 } else { 5000 });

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
pub fn start(state: Shared, program: PathBuf, source: Option<Source>) -> Status {
    let status = Status::default();
    let shared = status.clone();
    let Some(source) = source else { return status };
    std::thread::spawn(move || {
        // The program we replaced may still be closing.
        std::thread::sleep(PAUSE);
        install::remove_leftovers(&program);
        let mut last = None;
        loop {
            look(&state, &source, &program, &mut last, &shared);
            std::thread::sleep(PAUSE);
        }
    });
    status
}

/// If it is time to and the settings allow it.
fn look(state: &Shared, source: &Source, program: &Path, last: &mut Option<Instant>, status: &Status) {
    if state.lock().config.automatic_updates && last.is_none_or(|t| t.elapsed() > INTERVAL) {
        *last = Some(Instant::now());
        let result = fetch(source, program, Version::current(), status);
        *status.lock() = result.unwrap_or_else(|e| Progress::Failed(format!("{e:#}")));
    }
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

/// If a downloaded update was put in place, it has been started, and this program has to
/// end right after.
pub fn apply_and_restart(program: &Path, connect: bool) -> Result<bool> {
    let new = apply(program)?;
    if new {
        let me = std::process::id().to_string();
        let mut arguments = vec!["--after", &me];
        arguments.extend(connect.then_some("--connect"));
        install::start(program, &arguments)?;
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::State;
    use acre_dummy::{sign, site};
    use std::collections::BTreeMap;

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
        assert_eq!(pending(&folder.join("missing").join(install::PROGRAM), Version::current()), None);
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

    #[test]
    fn a_release_is_found_downloaded_and_started() {
        let folder = std::env::temp_dir().join(format!("crate-fetch-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // Any program will do; this one ends at once.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
        let setup = folder.join(SETUP);
        std::fs::copy(system, &setup).unwrap();
        let program = folder.join(install::PROGRAM);
        std::fs::write(&program, "the old one").unwrap();

        let text = toml::to_string(&acre_update::describe("999.0.0", &[&setup]).unwrap()).unwrap();
        let (seal, key) = sign(text.as_bytes());
        let releases = site(BTreeMap::from([
            ("/latest/download/update.toml".into(), text.into_bytes()),
            ("/latest/download/update.toml.sig".into(), seal),
            (format!("/download/v999.0.0/{SETUP}"), std::fs::read(&setup).unwrap()),
        ]));
        let source = Source { releases, key };
        let state = State::new(Config { automatic_updates: false, ..Config::default() }, None).shared();
        let status = Status::default();
        let mut last = None;
        let mut look = |source: &Source| {
            look(&state, source, &program, &mut last, &status);
            status.lock().clone()
        };
        assert_eq!(look(&source), Progress::Unknown, "not wanted");
        state.lock().config.automatic_updates = true;
        let version = Version::parse("999.0.0").unwrap();
        assert_eq!(look(&source), Progress::Ready(version));
        // Not again so soon.
        *status.lock() = Progress::Unknown;
        assert_eq!(look(&source), Progress::Unknown);

        // What has been downloaded stays, even if the site is gone.
        let nobody = Source { releases: "http://127.0.0.1:1".into(), key: source.key.clone() };
        assert_eq!(fetch(&nobody, &program, Version::current(), &status).unwrap(), Progress::Ready(version));
        assert!(apply_and_restart(&program, true).unwrap());
        assert_eq!(std::fs::read(&program).unwrap(), std::fs::read(&setup).unwrap());
        assert!(!apply_and_restart(&program, true).unwrap());

        assert!(fetch(&nobody, &program, Version::current(), &status).is_err());
        assert_eq!(fetch(&source, &program, version, &status).unwrap(), Progress::Latest);
        last_try(&folder);
    }

    /// The program just started may take a moment to end.
    fn last_try(folder: &Path) {
        for _ in 0..50 {
            if std::fs::remove_dir_all(folder).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{} is still in use", folder.display());
    }
}
