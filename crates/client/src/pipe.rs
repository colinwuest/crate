//! The two named pipes through which the ACRE2 game extension talks to its voice
//! plugin. We are the server side, as the TeamSpeak plugin was.

use crate::arma;
use crate::state::Shared;
use anyhow::{bail, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::IO::CancelIoEx;

#[derive(Clone)]
pub struct Names {
    /// We write, the game reads.
    pub from_us: String,
    /// The game writes, we read.
    pub to_us: String,
    /// Where the game writes its log.
    pub logs: Option<PathBuf>,
}

impl Default for Names {
    fn default() -> Self {
        // To run beside a game without getting in its way; not in what people download.
        #[cfg(debug_assertions)]
        if let Ok(name) = std::env::var("CRATE_PIPES") {
            return Self {
                from_us: format!(r"\\.\pipe\{name}_from"),
                to_us: format!(r"\\.\pipe\{name}_to"),
                logs: None,
            };
        }
        // Fixed by the extension DLL inside the mod.
        Self {
            from_us: r"\\.\pipe\acre_comm_pipe_fromTS".into(),
            to_us: r"\\.\pipe\acre_comm_pipe_toTS".into(),
            logs: arma::logs(),
        }
    }
}

const BUFFER: usize = 10_240;
/// The game reads into a buffer of this size; longer messages would arrive in pieces.
const GAME_LIMIT: usize = 4096;
const MAX_MESSAGE: usize = 1 << 20;
/// During a mission the game says something every two seconds. It does not hang up when the
/// mission ends, so going quiet is how one notices.
const SILENCE: Duration = Duration::from_secs(6);

struct Pipe(HANDLE);
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

impl Pipe {
    fn create(name: &str) -> std::io::Result<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER as u32,
                BUFFER as u32,
                0,
                std::ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    fn set_blocking(&self, blocking: bool) {
        let mode = PIPE_READMODE_MESSAGE | if blocking { PIPE_WAIT } else { PIPE_NOWAIT };
        unsafe { SetNamedPipeHandleState(self.0, &mode, std::ptr::null(), std::ptr::null()) };
    }

    /// Whether a client is on the line; starts listening again if one hung up.
    fn poll_connected(&self) -> bool {
        unsafe {
            match (ConnectNamedPipe(self.0, std::ptr::null_mut()), GetLastError()) {
                (0, ERROR_PIPE_CONNECTED) => true,
                (0, ERROR_NO_DATA) => {
                    DisconnectNamedPipe(self.0);
                    false
                }
                _ => false, // listening
            }
        }
    }

    /// Ends a `read` that is waiting in another thread.
    fn stop_reading(&self) {
        unsafe { CancelIoEx(self.0, std::ptr::null()) };
    }

    fn hang_up(&self) {
        unsafe { DisconnectNamedPipe(self.0) };
    }

    /// Reads one whole message; `None` once the game is gone.
    fn read(&self) -> Option<String> {
        let mut message = Vec::new();
        let mut buffer = [0u8; BUFFER];
        loop {
            let mut n = 0;
            let ok = unsafe { ReadFile(self.0, buffer.as_mut_ptr(), BUFFER as u32, &mut n, std::ptr::null_mut()) } != 0;
            let more = !ok && unsafe { GetLastError() } == ERROR_MORE_DATA;
            if !ok && !more {
                return None;
            }
            message.extend_from_slice(&buffer[..n as usize]);
            if message.len() > MAX_MESSAGE {
                return None;
            }
            if !more {
                let end = message.iter().position(|&b| b == 0).unwrap_or(message.len());
                return Some(String::from_utf8_lossy(&message[..end]).into_owned());
            }
        }
    }

    fn write(&self, text: &str) -> bool {
        if text.len() >= GAME_LIMIT {
            return true;
        }
        let bytes: Vec<u8> = text.bytes().chain([0]).collect();
        let mut n = 0;
        unsafe { WriteFile(self.0, bytes.as_ptr(), bytes.len() as u32, &mut n, std::ptr::null_mut()) != 0 }
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Serves the game until `stop` is set (checked while no game is connected).
pub fn start(state: Shared, names: Names, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            if let Err(e) = serve(&state, &names, &stop) {
                state.lock().problems.insert("game", format!("{e:#}"));
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    })
}

fn serve(state: &Shared, names: &Names, stop: &AtomicBool) -> Result<()> {
    let open = |name: &str| match Pipe::create(name) {
        Err(e) if matches!(e.raw_os_error().map(|c| c as u32), Some(ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY)) => {
            bail!("Another program already holds the connection to Arma: TeamSpeak with its ACRE2 plugin, or a second copy of this one. Close it.")
        }
        other => Ok(other?),
    };
    let to_us = open(&names.to_us)?;
    let from_us = open(&names.from_us)?;
    state.lock().problems.remove("game");
    while !stop.load(Ordering::Relaxed) {
        // Evaluated separately: each poll also (re)starts listening.
        let (a, b) = (from_us.poll_connected(), to_us.poll_connected());
        if !(a && b) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        from_us.set_blocking(true);
        to_us.set_blocking(true);
        let (sender, receiver) = sync_channel::<String>(4096);
        let (heard, news) = channel();
        let version = names.logs.as_deref().and_then(arma::acre_version);
        std::thread::scope(|scope| {
            scope.spawn(|| write_all(&from_us, receiver));
            scope.spawn(|| watch(&to_us, news));
            {
                let mut s = state.lock();
                s.on_game_connected(sender);
                s.engine.on_mod_version(version.as_deref().unwrap_or_default());
            }
            while let Some(message) = to_us.read() {
                let _ = heard.send(());
                state.lock().on_game_message(&message);
            }
            drop(heard);
            // Drops the sender, and frees a writer stuck on a game that stopped reading.
            state.lock().on_game_disconnected();
            from_us.hang_up();
            to_us.hang_up();
        });
        from_us.set_blocking(false);
        to_us.set_blocking(false);
    }
    Ok(())
}

/// Stops reading from a game that has gone quiet.
fn watch(pipe: &Pipe, news: Receiver<()>) {
    loop {
        match news.recv_timeout(SILENCE) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => pipe.stop_reading(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn write_all(pipe: &Pipe, messages: Receiver<String>) {
    for m in messages {
        if !pipe.write(&m) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::State;
    use std::io::{Read, Write};

    fn open(name: &str) -> std::io::Result<std::fs::File> {
        std::fs::File::options().read(true).write(true).open(name)
    }

    /// Like the game's extension, which never says goodbye.
    #[test]
    fn a_line_survives_whoever_is_on_it() {
        let name = format!(r"\\.\pipe\acre_line_{}", std::process::id());
        let pipe = Pipe::create(&name).unwrap();
        assert!(!pipe.poll_connected());
        // Gone before anybody noticed.
        drop(open(&name).unwrap());
        assert!(!pipe.poll_connected());
        assert!(!pipe.poll_connected(), "it only listens again now");

        let mut game = open(&name).unwrap();
        assert!(pipe.poll_connected());
        pipe.set_blocking(true);
        assert!(pipe.write(&"x".repeat(GAME_LIMIT)), "left out, but no reason to hang up");
        assert!(pipe.write("short"));
        let mut buffer = [0; GAME_LIMIT];
        assert_eq!(game.read(&mut buffer).unwrap(), 6);
        // Longer than anything the game has to say.
        std::thread::scope(|s| {
            s.spawn(|| game.write_all(&vec![b'x'; MAX_MESSAGE + BUFFER]));
            assert_eq!(pipe.read(), None);
            pipe.hang_up();
        });
        assert_eq!(pipe.read(), None);
        // What is still to be said is dropped with the line.
        let (say, messages) = sync_channel(10);
        ["a", "b"].iter().for_each(|m| say.send((*m).to_owned()).unwrap());
        write_all(&pipe, messages);
        assert!(say.send("c".into()).is_err());
    }

    #[test]
    fn two_programs_cannot_both_serve_the_game() {
        assert!(Names::default().to_us.ends_with("acre_comm_pipe_toTS"));
        let name = |n: &str| format!(r"\\.\pipe\acre_twice_{}_{n}", std::process::id());
        let names = Names { from_us: name("from"), to_us: name("to"), logs: None };
        let first = Pipe::create(&names.to_us).unwrap();
        let state = State::new(Config::default(), None).shared();
        let stop = Arc::new(AtomicBool::new(false));
        let serving = start(state.clone(), names, stop.clone());
        let begin = std::time::Instant::now();
        while !state.lock().problems.contains_key("game") {
            assert!(begin.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(state.lock().problems["game"].starts_with("Another program"));
        // The other one ends.
        drop(first);
        while state.lock().problems.contains_key("game") {
            assert!(begin.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
        serving.join().unwrap();
    }
}
