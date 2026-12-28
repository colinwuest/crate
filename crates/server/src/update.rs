//! Keeps the server up to date by itself, at a moment when nobody is in a mission.

use crate::Watch;
use acre_update::{Source, Version, SERVER};
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(4 * 3600);
/// Between two missions everyone may be out of the channel for a moment.
const QUIET: Duration = Duration::from_secs(5 * 60);

pub struct Updater {
    pub source: Source,
    pub current: Version,
    /// The program to replace.
    pub program: PathBuf,
    /// Where `server.toml` is.
    pub folder: PathBuf,
    pub quiet: Duration,
}

impl Updater {
    /// For the program that is running. `None` for one that is being worked on.
    pub fn new(folder: &Path) -> Result<Option<Self>> {
        let program = std::env::current_exe()?.canonicalize()?;
        let mut updater =
            Self { source: Source::default(), current: current(), program, folder: folder.into(), quiet: QUIET };
        if cfg!(debug_assertions) {
            // Tests bring releases of their own. Not in what people download.
            let Ok(releases) = std::env::var("CRATE_RELEASES") else { return Ok(None) };
            let key = std::fs::read(std::env::var("CRATE_RELEASES_KEY")?)?;
            updater.source = Source { releases, key };
            updater.quiet = Duration::from_millis(500);
        }
        Ok(Some(updater))
    }

    /// Downloads what is newer than `than`, and makes sure that it runs here.
    pub fn fetch(&self, than: Version) -> Result<Option<(Version, PathBuf)>> {
        let Some(release) = self.source.newer(than)? else { return Ok(None) };
        let version = release.version()?;
        let name = SERVER.context("there is no ready-made server for this kind of computer; it has to be built")?;
        let new = self.beside(version, "new");
        self.source.download(&release, name, &new)?;
        let good = self.adopt(&new).and_then(|()| self.try_out(&new, version));
        if good.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        good.with_context(|| format!("CRATE {version} does not run here"))?;
        Ok(Some((version, new)))
    }

    fn beside(&self, version: Version, kind: &str) -> PathBuf {
        self.program.with_file_name(format!("crate-server-{version}.{kind}"))
    }

    /// May be started by whoever may start the present one.
    fn adopt(&self, new: &Path) -> Result<()> {
        if cfg!(unix) {
            std::fs::set_permissions(new, std::fs::metadata(&self.program)?.permissions())?;
        }
        Ok(())
    }

    /// Has it look at the configuration, while the present one is still working.
    fn try_out(&self, new: &Path, version: Version) -> Result<()> {
        let mut command = Command::new(new);
        command.arg("--check").arg(&self.folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let start = Instant::now();
        while child.try_wait()?.is_none() {
            if start.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                bail!("it does not answer");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output()?;
        ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
        // One that takes itself for another version would update forever.
        let said = String::from_utf8_lossy(&output.stdout);
        ensure!(said.lines().next() == Some(&title(version)), "it says it is {said:?}");
        Ok(())
    }

    /// Puts it in the place of the present one, which goes on running.
    pub fn install(&self, new: &Path) -> Result<()> {
        let old = self.beside(self.current, "old");
        // Windows does not allow to overwrite a running program, but to rename it.
        if cfg!(windows) {
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&self.program, &old).with_context(|| format!("replacing {}", self.program.display()))?;
        }
        let result = std::fs::rename(new, &self.program);
        if result.is_err() && cfg!(windows) {
            std::fs::rename(&old, &self.program)?;
        }
        result.with_context(|| format!("replacing {}", self.program.display()))
    }

    /// What earlier updates could not remove, as it was still running.
    pub fn clean_up(&self) {
        let Some(files) = self.program.parent().and_then(|f| std::fs::read_dir(f).ok()) else { return };
        for file in files.flatten() {
            let name = file.file_name();
            let middle = name.to_str().and_then(|n| n.strip_prefix("crate-server-"));
            let version = middle.and_then(|m| ["old", "new", "part"].iter().find_map(|k| m.strip_suffix(k)));
            if version.and_then(|v| v.strip_suffix('.')).and_then(Version::parse).is_some() {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    /// Ends once a newer version is in place and wants to be started.
    pub async fn keep_up(self: Arc<Self>, watch: Watch) {
        let mut ready: Option<(Version, PathBuf)> = None;
        let mut last_trouble = String::new();
        loop {
            let than = ready.as_ref().map_or(self.current, |r| r.0);
            let me = self.clone();
            let found = tokio::task::spawn_blocking(move || me.fetch(than)).await;
            let mut trouble = match found.unwrap_or_else(|e| Err(e.into())) {
                Ok(Some(new)) => {
                    println!("CRATE {} is ready. It will be installed when nobody is in a mission.", new.0);
                    ready = Some(new);
                    None
                }
                Ok(None) => None,
                Err(e) => Some(e),
            };
            let until = tokio::time::Instant::now() + INTERVAL;
            if let Some((version, new)) = &ready {
                if tokio::time::timeout_at(until, watch.quiet_for(self.quiet)).await.is_ok() {
                    match self.install(new) {
                        Ok(()) => {
                            println!("Restarting as CRATE {version}");
                            watch.tell_everyone("The server is updating itself. You will be back in a moment.");
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            return;
                        }
                        Err(e) => (trouble, ready) = (Some(e), None),
                    }
                }
            }
            if let Some(e) = trouble {
                // Once is enough.
                let text = format!("Could not update: {e:#}");
                if text != last_trouble {
                    println!("{text}");
                    last_trouble = text;
                }
            }
            tokio::time::sleep_until(until).await;
        }
    }
}

/// How the program introduces itself, also to the one it is to replace.
pub fn title(version: Version) -> String {
    format!("CRATE server {version}")
}

pub fn current() -> Version {
    if cfg!(debug_assertions) {
        // Tests write another version behind the end of the program.
        let program = std::env::current_exe().and_then(std::fs::read).unwrap_or_default();
        let end = String::from_utf8_lossy(&program[program.len().saturating_sub(20)..]).into_owned();
        if let Some(version) = end.split_once("VERSION=").and_then(|(_, v)| Version::parse(v)) {
            return version;
        }
    }
    Version::current()
}

const RESTARTED: &str = "CRATE_RESTARTED";

/// Whether this program was started by the one it replaced.
pub fn restarted() -> bool {
    std::env::var_os(RESTARTED).is_some()
}

/// Becomes the new program, under the same process id: whatever watches over the
/// server does not even notice.
#[cfg(unix)]
pub fn restart(program: &Path) -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(Command::new(program).args(std::env::args_os().skip(1)).env(RESTARTED, "1").exec())
        .with_context(|| format!("starting {}", program.display()))
}

/// Windows cannot do that. Instead the first program stays, does nothing but wait for the
/// new one, and starts the next if that is replaced in turn. So a console or a service
/// manager keeps its process.
#[cfg(windows)]
pub fn restart(program: &Path) -> Result<ExitCode> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{Console::*, JobObjects::*};
    /// Tells the first program to start the next.
    const AGAIN: u8 = 75;
    if restarted() {
        return Ok(ExitCode::from(AGAIN));
    }
    unsafe extern "system" fn leave_it_to_the_other(event: u32) -> windows_sys::core::BOOL {
        if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            // We are ended when this returns, and the other needs time to say goodbye.
            std::thread::sleep(Duration::from_secs(10));
        }
        1
    }
    let job = unsafe {
        SetConsoleCtrlHandler(Some(leave_it_to_the_other), 1);
        // If somebody ends this program, the other is to end as well.
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&limits) as u32;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
        job
    };
    loop {
        let mut command = Command::new(program);
        command.args(std::env::args_os().skip(1)).env(RESTARTED, "1");
        let mut child = command.spawn().with_context(|| format!("starting {}", program.display()))?;
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) };
        let end = child.wait()?;
        if end.code() != Some(AGAIN.into()) {
            return Ok(if end.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
    }
}
