//! System-wide keys: the talk key has to work while the game has the keyboard.

use crate::state::{Shared, State};
use std::time::Duration;

#[cfg(windows)]
pub fn is_down(key: u16) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(key as i32) as u16 & 0x8000 != 0 }
}

#[cfg(not(windows))]
pub fn is_down(_: u16) -> bool {
    false
}

/// Any key currently held, for choosing a new one. Skips the left and right mouse
/// buttons and the codes that merely repeat left/right Ctrl, Shift and Alt.
pub fn any_down() -> Option<u16> {
    (3..=254).filter(|k| !(0x10..=0x12).contains(k)).find(|&k| is_down(k))
}

pub fn name(key: u16) -> String {
    match key {
        4 => "Middle mouse".into(),
        5 => "Mouse 4".into(),
        6 => "Mouse 5".into(),
        0x70..=0x87 => format!("F{}", key - 0x6f),
        _ => system_name(key).unwrap_or_else(|| format!("Key {key}")),
    }
}

#[cfg(windows)]
fn system_name(key: u16) -> Option<String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MapVirtualKeyW, MAPVK_VK_TO_VSC_EX};
    let mut text = [0u16; 64];
    let n = unsafe {
        let scan = MapVirtualKeyW(key as u32, MAPVK_VK_TO_VSC_EX);
        // Arrows, Insert, Home and so on share scan codes with the number pad.
        let extended = scan & 0xe000 != 0 || matches!(key, 0x21..=0x28 | 0x2d | 0x2e | 0x6f | 0x90);
        GetKeyNameTextW(((scan & 0xff) << 16 | (extended as u32) << 24) as i32, text.as_mut_ptr(), 64)
    };
    (n > 0).then(|| String::from_utf16_lossy(&text[..n as usize]))
}

#[cfg(not(windows))]
fn system_name(_: u16) -> Option<String> {
    None
}

/// Watches the configured keys, and keeps the state's clock ticking.
pub fn start(state: Shared) {
    std::thread::spawn(move || {
        let mut before = (false, false);
        loop {
            {
                let mut s = state.lock();
                before = act(&mut s, before, is_down);
                s.tick();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

/// Whether a key is one that is needed for writing a text.
fn writes(key: u16) -> bool {
    matches!(key, 0x08 | 0x0d | 0x10 | 0x20..=0x28 | 0x2e | 0x30..=0x5a | 0x60..=0x6f | 0xa0 | 0xa1 | 0xba..=0xe2)
}

/// Does what the held keys mean. Takes and returns whether those for muting were down.
fn act(s: &mut State, before: (bool, bool), is_down: impl Fn(u16) -> bool) -> (bool, bool) {
    let held = |k: Option<u16>| k.is_some_and(|k| !(s.typing && writes(k)) && is_down(k));
    let c = &s.config;
    let (talk, mic, sound) = (held(c.talk_key), held(c.mute_microphone_key), held(c.mute_sound_key));
    s.talk_key_down = talk;
    let (m, a) = (s.microphone_muted, s.sound_muted);
    if (mic && !before.0) || (sound && !before.1) {
        s.set_muted(m ^ (mic && !before.0), a ^ (sound && !before.1));
    }
    (mic, sound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn keys_do_what_they_are_set_to() {
        let config =
            Config { talk_key: Some(86), mute_microphone_key: Some(77), mute_sound_key: Some(78), ..Config::default() };
        let mut s = State::new(config, None);
        let mut before = (false, false);
        let mut now = |s: &mut State, down: &[u16]| {
            before = act(s, before, |k| down.contains(&k));
            (s.talk_key_down, s.microphone_muted, s.sound_muted)
        };
        assert_eq!(now(&mut s, &[1, 2]), (false, false, false));
        assert_eq!(now(&mut s, &[86]), (true, false, false));
        // Once for each press, however long it is held.
        assert_eq!(now(&mut s, &[86, 77]), (true, true, false));
        assert_eq!(now(&mut s, &[77]), (false, true, false));
        assert_eq!(now(&mut s, &[77, 78]), (false, true, true));
        assert_eq!(now(&mut s, &[]), (false, true, true));
        assert_eq!(now(&mut s, &[77]), (false, false, true));
        // Not while they are letters of a message; others still do.
        s.typing = true;
        assert_eq!(now(&mut s, &[]), (false, false, true));
        assert_eq!(now(&mut s, &[86, 77]), (false, false, true));
        s.config.talk_key = Some(0x70);
        assert_eq!(now(&mut s, &[0x70]), (true, false, true));
    }

    #[test]
    fn keys_have_names() {
        assert_eq!([4, 5, 6, 0x70, 0x87].map(name), ["Middle mouse", "Mouse 4", "Mouse 5", "F1", "F24"]);
        assert_eq!(name(0xff), "Key 255");
        #[cfg(windows)]
        assert_eq!(name(86), "V");
        // Whatever is being pressed while this runs.
        let _ = any_down();
    }
}
