//! What asks questions or uses the clipboard, on a desktop of its own that nobody sees:
//! a test must not pop up in front of people, nor replace what they have copied.
//! There is only one test here, as this applies to the whole process.
#![cfg(windows)]

use acre_client::{console, install, setup, test_voice};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::StationsAndDesktops::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ALL: u32 = 0x1000_0000;

/// Answers message boxes, one after the other.
fn answering<T>(desktop: usize, buttons: &[i32], during: impl FnOnce() -> T) -> T {
    std::thread::scope(|scope| {
        let helper = scope.spawn(move || unsafe {
            assert!(SetThreadDesktop(desktop as HDESK) != 0);
            let start = Instant::now();
            let mut buttons = buttons.iter();
            let mut next = buttons.next();
            while let Some(button) = next {
                let window = FindWindowW(windows_sys::w!("#32770"), windows_sys::w!("CRATE"));
                if !window.is_null() {
                    // It is called like our window, but closing what is running leaves it alone.
                    install::close_running(&std::env::current_exe().unwrap());
                    assert!(IsWindow(window) != 0);
                    while IsWindow(window) != 0 {
                        // The first may come before it is ready.
                        match *button {
                            IDOK => PostMessageW(window, WM_CLOSE, 0, 0),
                            other => PostMessageW(window, WM_COMMAND, other as usize, 0),
                        };
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    next = buttons.next();
                }
                assert!(start.elapsed() < Duration::from_secs(10), "it asked nothing");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let result = during();
        helper.join().unwrap();
        result
    })
}

/// The question, and then what came of it.
fn twice<T>(desktop: usize, during: impl FnOnce() -> T) -> T {
    answering(desktop, &[IDYES, IDOK], during)
}

#[test]
fn questions_and_the_clipboard() {
    let desktop = unsafe {
        let station = CreateWindowStationW(std::ptr::null(), 0, ALL, std::ptr::null());
        assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
        let desktop =
            CreateDesktopW(windows_sys::w!("tests"), std::ptr::null(), std::ptr::null(), 0, ALL, std::ptr::null());
        assert!(!desktop.is_null() && SetThreadDesktop(desktop) != 0);
        desktop as usize
    };

    // Removing it, after a no, a yes, and one that goes wrong.
    let root = std::env::temp_dir().join(format!("crate-desktop-{}", std::process::id()));
    let places = || install::Places {
        folder: root.join("CRATE"),
        start_menu: root.clone(),
        desktop: root.clone(),
        window: root.join("window"),
        registry: format!(r"Software\crate-desktop-{}", std::process::id()),
    };
    std::fs::create_dir_all(places().folder).unwrap();
    std::fs::write(places().program(), "a program").unwrap();
    let success = format!("{:?}", std::process::ExitCode::SUCCESS);
    let no = answering(desktop, &[IDNO], || setup::uninstall(Ok(places()), false));
    assert_eq!(format!("{no:?}"), success);
    assert!(places().program().exists());
    let yes = twice(desktop, || setup::uninstall(Ok(places()), false));
    assert_eq!(format!("{yes:?}"), success);
    assert!(!places().folder.exists());
    let failed = twice(desktop, || setup::uninstall(Err(anyhow::anyhow!("no such place")), false));
    assert_ne!(format!("{failed:?}"), success);

    // The test voice puts its script where it can be pasted from.
    unsafe { std::env::set_var("APPDATA", &root) };
    assert!(console::run(|| true).unwrap_err().to_string().contains("connect to your server first"));
    let folder = root.join("crate-voice");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.toml"), "name = \"Ann\"\nserver = \"127.0.0.1:1\"\n").unwrap();
    let some = |mut n: u32| {
        move || {
            n -= 1;
            n > 0
        }
    };
    console::run(some(50)).unwrap();
    assert_eq!(arboard::Clipboard::new().unwrap().get_text().unwrap(), test_voice::SCRIPT);
    // Without Windows' speech there is still the rest.
    unsafe { std::env::set_var("PATH", "") };
    console::run(some(5)).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
