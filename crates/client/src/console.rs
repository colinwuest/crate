//! The test voice: gives a soldier in your own mission a voice, to try ACRE without
//! other people. Runs in a console.

use crate::config::Config;
use crate::test_voice::{TestVoice, PREFIX, SCRIPT};
use anyhow::{ensure, Context, Result};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::{AllocConsole, SetConsoleTitleW};

pub fn main() -> ExitCode {
    // The program normally has a window instead.
    unsafe {
        AllocConsole();
        SetConsoleTitleW(windows_sys::w!("CRATE test voice"));
    }
    // Otherwise it goes on until its window is closed.
    let Err(e) = run(|| true) else { return ExitCode::SUCCESS };
    // Started by double-click, the window would vanish with the message.
    println!("\n{e:#}\n\nPress Enter to close.");
    let _ = std::io::stdin().read_line(&mut String::new());
    ExitCode::FAILURE
}

/// For as long as `go_on` says so.
pub fn run(go_on: impl FnMut() -> bool) -> Result<()> {
    println!("CRATE: test voice\n");
    let (config, _) = Config::load(&Config::prepare_folder().join("config.toml"));
    ensure!(!config.server.is_empty(), "Start CRATE and connect to your server first.");
    let sample = speak().unwrap_or_else(|e| {
        println!("Windows' speech is not available ({e:#}). Only \"repeat what I say\" will work.\n");
        Vec::new()
    });
    let mut voice = TestVoice::new(&config, sample)?;
    let mut clipboard = arboard::Clipboard::new()?;
    clipboard.set_text(SCRIPT).context("The clipboard is in use by another program. Try again.")?;
    println!("1. Host a multiplayer mission from the editor, with CRATE running.");
    println!("2. Press Esc, paste into the debug console (it is on the clipboard now), LOCAL EXEC.");
    println!("3. A soldier appears in front of you. Tell him what to do from the scroll-wheel menu.\n");
    println!("Others in your channel hear him too. Close this window to end.\n");

    obey(&mut voice, || clipboard.get_text().ok(), |line| println!("{line}"), go_on);
    Ok(())
}

/// Lets the voice live, in real time.
fn obey(
    voice: &mut TestVoice,
    mut clipboard: impl FnMut() -> Option<String>,
    mut say: impl FnMut(&str),
    mut go_on: impl FnMut() -> bool,
) {
    let mut reports = Reports::default();
    let mut next = Instant::now();
    let mut n = 0u64;
    while go_on() {
        if n.is_multiple_of(20) {
            reports.next(voice, clipboard()).iter().for_each(|line| say(line));
        }
        voice.frame();
        next += Duration::from_millis(10);
        let now = Instant::now();
        // Without catching up on what was missed while the machine was busy or asleep.
        next = next.max(now);
        std::thread::sleep(next - now);
        n += 1;
    }
}

/// Carries out commands, and tells what is new.
#[derive(Default)]
struct Reports {
    last_line: String,
    last_problem: String,
}

impl Reports {
    /// The soldier's menu in the game leaves its commands on the clipboard.
    fn next(&mut self, voice: &mut TestVoice, clipboard: Option<String>) -> Vec<String> {
        let mut news = Vec::new();
        let line = clipboard.unwrap_or_default();
        if line.starts_with(PREFIX) && line != self.last_line {
            news.extend(voice.command(&line));
            self.last_line = line;
        }
        let mut s = voice.state.lock();
        news.extend(s.notices.drain(..));
        let problem = s.problems.get("connection").cloned().unwrap_or_default();
        if problem != self.last_problem && !problem.is_empty() {
            news.push(problem.clone());
        }
        self.last_problem = problem;
        news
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_from_the_game_are_obeyed_once() {
        let config = Config { name: "Ann".into(), server: "127.0.0.1:1".into(), ..Config::default() };
        let mut voice = TestVoice::new(&config, vec![]).unwrap();
        let mut reports = Reports::default();
        let mut next = |line: &str| reports.next(&mut voice, Some(line.into()));
        assert!(next("something the user copied").is_empty());
        assert_eq!(next("crate-test:2:5,repeat,"), ["Unit 2:5 repeats what you say, once you stop."]);
        assert!(next("crate-test:2:5,repeat,").is_empty());
        assert!(next("crate-test:2:5,talk,")[0].contains("no recorded voice"));
        assert_eq!(next("crate-test:2:5,quiet,"), ["Quiet."]);

        voice.state.lock().problems.insert("connection", "nobody there".into());
        voice.state.lock().notice("hello");
        assert_eq!(reports.next(&mut voice, None), ["hello", "nobody there"]);
        assert!(reports.next(&mut voice, None).is_empty());
    }

    #[test]
    fn windows_can_speak() {
        match speak() {
            Ok(speech) => assert!(speech.len() > 48_000 * 3),
            // Not installed everywhere; then there is a reason to show.
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }

    #[test]
    fn lives_in_real_time() {
        let config = Config { name: "Ann".into(), server: "127.0.0.1:1".into(), ..Config::default() };
        let mut voice = TestVoice::new(&config, vec![0.1; 4800]).unwrap();
        let (begin, mut frames, mut said) = (Instant::now(), 0, Vec::new());
        let go_on = || {
            frames += 1;
            frames <= 50
        };
        obey(&mut voice, || Some("crate-test:2:5,talk,".into()), |line| said.push(line.to_owned()), go_on);
        assert!(said.contains(&"Unit 2:5 is talking.".to_owned()), "{said:?}");
        assert!((400..900).contains(&begin.elapsed().as_millis()), "{:?}", begin.elapsed());
    }
}
