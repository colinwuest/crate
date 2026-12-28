//! System-wide keys: the talk key has to work while the game has the keyboard.

use crate::state::Shared;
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
                let held = |k: Option<u16>| k.is_some_and(is_down);
                let c = &s.config;
                let (talk, mic, sound) = (held(c.talk_key), held(c.mute_microphone_key), held(c.mute_sound_key));
                s.talk_key_down = talk;
                let (m, a) = (s.microphone_muted, s.sound_muted);
                if (mic && !before.0) || (sound && !before.1) {
                    s.set_muted(m ^ (mic && !before.0), a ^ (sound && !before.1));
                }
                before = (mic, sound);
                s.tick();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}
