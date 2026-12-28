//! Keeps the server up to date by itself, at a moment when nobody is in a mission.

use crate::Watch;
use acre_update::{Source, Version, SERVER};
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tests cannot wait that long.
const INTERVAL: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 4 * 3600 });
/// Between two missions everyone may be out of the channel for a moment.
const QUIET: Duration = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 5 * 60_000 });
/// For a new version to look at the configuration.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Updater {
    pub source: Source,
    pub current: Version,
    /// The program to replace.
    pub program: PathBuf,
    /// Where `server.toml` is.
    pub folder: PathBuf,
}

impl Updater {
    /// For the program that is running. `None` for one that is being worked on.
    pub fn new(folder: &Path) -> Result<Option<Self>> {
        let program = std::env::current_exe()?.canonicalize()?;
        let source = Source::usual()?;
        Ok(source.map(|source| Self { source, current: Version::current(), program, folder: folder.into() }))
    }

    /// Downloads what is newer than `than`, and makes sure that it runs here.
    pub fn fetch(&self, than: Version) -> Result<Option<(Version, PathBuf)>> {
        let Some(release) = self.source.newer(than)? else { return Ok(None) };
        let version = release.version()?;
        let name = SERVER.context("there is no ready-made server for this kind of computer; it has to be built")?;
        let new = self.beside(version, "new");
        self.source.download(&release, name, &new)?;
        // May be started by whoever may start the present one.
        #[cfg(unix)]
        std::fs::set_permissions(&new, std::fs::metadata(&self.program)?.permissions())?;
        let good = self.try_out(&new, version);
        if good.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        good.with_context(|| format!("CRATE {version} does not run here"))?;
        Ok(Some((version, new)))
    }

    fn beside(&self, version: Version, kind: &str) -> PathBuf {
        self.program.with_file_name(format!("crate-server-{version}.{kind}"))
    }

    /// Has it look at the configuration, while the present one is still working.
    fn try_out(&self, new: &Path, version: Version) -> Result<()> {
        let mut command = Command::new(new);
        command.arg("--check").arg(&self.folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = answer(command.spawn()?, PATIENCE)?;
        ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
        // One that takes itself for another version would update forever.
        let said = String::from_utf8_lossy(&output.stdout);
        ensure!(said.lines().next() == Some(&title(version)), "it says it is {said:?}");
        Ok(())
    }

    /// Puts it in the place of the present one, which goes on running.
    pub fn install(&self, new: &Path) -> Result<()> {
        // Windows does not allow to overwrite a running program, but to rename it.
        #[cfg(windows)]
        let old = self.beside(self.current, "old");
        #[cfg(windows)]
        let _ = std::fs::remove_file(&old);
        #[cfg(windows)]
        std::fs::rename(&self.program, &old).with_context(|| format!("replacing {}", self.program.display()))?;
        let result = std::fs::rename(new, &self.program);
        #[cfg(windows)]
        if result.is_err() {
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
                if tokio::time::timeout_at(until, watch.quiet_for(QUIET)).await.is_ok() {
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

/// What it says, if it ends in time.
fn answer(mut child: Child, patience: Duration) -> Result<Output> {
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > patience {
            let _ = child.kill();
            bail!("it does not answer");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(child.wait_with_output()?)
}

/// How the program introduces itself, also to the one it is to replace.
pub fn title(version: Version) -> String {
    format!("CRATE server {version}")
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

/// For the first program, when a console sends an event to both.
#[cfg(windows)]
unsafe extern "system" fn leave_it_to_the_other(event: u32) -> windows_sys::core::BOOL {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        // We are ended when this returns, and the other needs time to say goodbye.
        std::thread::sleep(Duration::from_secs(if cfg!(test) { 1 } else { 10 }));
    }
    1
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_hangs_is_given_up() {
        let (program, wait) = if cfg!(windows) { ("ping", ["-n", "30"]) } else { ("sleep", ["30", "0"]) };
        let mut command = Command::new(program);
        command.args(wait).stdout(Stdio::null());
        if cfg!(windows) {
            command.arg("127.0.0.1");
        }
        let error = answer(command.spawn().unwrap(), Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.to_string(), "it does not answer");
    }

    #[test]
    fn a_failed_exchange_is_undone() {
        let folder = std::env::temp_dir().join(format!("crate-undone-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let updater = Updater {
            source: Source::default(),
            current: Version::current(),
            program: folder.join("crate-server"),
            folder: folder.clone(),
        };
        std::fs::write(&updater.program, "the old one").unwrap();
        let error = updater.install(&folder.join("missing")).unwrap_err();
        assert!(error.to_string().starts_with("replacing"), "{error}");
        assert_eq!(std::fs::read_to_string(&updater.program).unwrap(), "the old one");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn closing_the_console_leaves_time_for_a_goodbye() {
        use windows_sys::Win32::System::Console::{CTRL_CLOSE_EVENT, CTRL_C_EVENT};
        let begin = Instant::now();
        assert_eq!(unsafe { leave_it_to_the_other(CTRL_C_EVENT) }, 1);
        assert!(begin.elapsed() < Duration::from_millis(500));
        assert_eq!(unsafe { leave_it_to_the_other(CTRL_CLOSE_EVENT) }, 1);
        assert!(begin.elapsed() >= Duration::from_secs(1));
    }
}
