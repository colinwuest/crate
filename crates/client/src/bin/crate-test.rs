//! Gives a soldier in your own mission a voice, to try ACRE without other people.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    windows::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
mod windows {
    use acre_client::config::Config;
    use acre_client::test_voice::{TestVoice, PREFIX, SCRIPT};
    use anyhow::{ensure, Context, Result};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    pub fn main() -> Result<()> {
        let result = run();
        if let Err(e) = &result {
            // Started by double-click, the window would vanish with the message.
            println!("\n{e:#}\n\nPress Enter to close.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        result
    }

    fn run() -> Result<()> {
        println!("CRATE: test voice\n");
        let (config, _) = Config::load(&Config::prepare_folder().join("config.toml"));
        ensure!(!config.server.is_empty(), "Start CRATE and connect to your server first.");
        let sample = speak().unwrap_or_else(|e| {
            println!("Windows' speech is not available ({e:#}). Only \"repeat what I say\" will work.\n");
            Vec::new()
        });
        let mut voice = TestVoice::new(&config, sample)?;
        ensure!(set_clipboard(SCRIPT), "The clipboard is in use by another program. Try again.");
        println!("1. Host a multiplayer mission from the editor, with CRATE running.");
        println!("2. Press Esc, paste into the debug console (it is on the clipboard now), LOCAL EXEC.");
        println!("3. A soldier appears in front of you. Tell him what to do from the scroll-wheel menu.\n");
        println!("Others in your channel hear him too. Close this window to end.\n");

        let mut last_line = String::new();
        let mut last_problem = String::new();
        let mut next = Instant::now();
        let mut n = 0u64;
        loop {
            if n.is_multiple_of(20) {
                let line = clipboard().unwrap_or_default();
                if line.starts_with(PREFIX) && line != last_line {
                    if let Some(answer) = voice.command(&line) {
                        println!("{answer}");
                    }
                    last_line = line;
                }
                let mut s = voice.state.lock();
                s.notices.drain(..).for_each(|n| println!("{n}"));
                let problem = s.problems.get("connection").cloned().unwrap_or_default();
                if problem != last_problem && !problem.is_empty() {
                    println!("{problem}");
                }
                last_problem = problem;
            }
            voice.frame();
            next += Duration::from_millis(10);
            let now = Instant::now();
            if next < now {
                next = now; // the machine was busy or asleep
            }
            std::thread::sleep(next - now);
            n += 1;
        }
    }

    /// Has Windows read out something to listen to.
    fn speak() -> Result<Vec<f32>> {
        const TEXT: &str = "This is a test voice. Walk around me, turn your head, and listen where I am. \
            One, two, three, four, five. Now try the radio, and move further away.";
        let file = std::env::temp_dir().join(format!("crate-test-{}.wav", std::process::id()));
        let script = "Add-Type -AssemblyName System.Speech; \
            $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000, 'Sixteen', 'Mono'); \
            $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
            $s.SetOutputToWaveFile($env:ACRE_TEST_FILE, $f); $s.Speak($env:ACRE_TEST_TEXT); $s.Dispose()";
        let run = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("ACRE_TEST_FILE", &file)
            .env("ACRE_TEST_TEXT", TEXT)
            .output()?;
        let data = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        ensure!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr).lines().next().unwrap_or("it failed"));
        let samples = acre_core::sound::parse_wav(&data?).context("unexpected sound format")?;
        ensure!(samples.iter().any(|s| s.unsigned_abs() > 500), "it stayed silent");
        Ok(samples.iter().map(|&s| s as f32 / 32_768.0).collect())
    }

    fn clipboard() -> Option<String> {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT as u32);
            let mut text = None;
            if !handle.is_null() {
                let p = GlobalLock(handle) as *const u16;
                if !p.is_null() {
                    // Ours are short; anything longer is someone else's business.
                    let limit = (GlobalSize(handle) / 2).min(512);
                    let units = std::slice::from_raw_parts(p, limit);
                    let end = units.iter().position(|&c| c == 0).unwrap_or(limit);
                    text = Some(String::from_utf16_lossy(&units[..end]));
                    GlobalUnlock(handle);
                }
            }
            CloseClipboard();
            text
        }
    }

    fn set_clipboard(text: &str) -> bool {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return false;
            }
            EmptyClipboard();
            let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
            let p = if memory.is_null() { std::ptr::null_mut() } else { GlobalLock(memory) as *mut u16 };
            let mut done = false;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
                GlobalUnlock(memory);
                done = !SetClipboardData(CF_UNICODETEXT as u32, memory).is_null();
            }
            if !done && !memory.is_null() {
                GlobalFree(memory);
            }
            CloseClipboard();
            done
        }
    }
}
