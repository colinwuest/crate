//! What asks questions or uses the clipboard, on a desktop of its own that nobody sees:
//! a test must not pop up in front of people, nor replace what they have copied.
//! There is only one test here, as this applies to the whole process.
#![cfg(windows)]

use acre_client::{console, install, setup, test_voice};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::StationsAndDesktops::*;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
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

/// Types this as the name of a file and chooses it, or cancels. Now and then the dialog of
/// Windows stays empty on a desktop like this one when the PC is busy, and does not even
/// close. Then there is another one.
fn choosing(desktop: usize, name: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    (0..5).find_map(|_| choosing_once(desktop, name)).expect("a dialog that works")
}

fn choosing_once(desktop: usize, name: Option<&std::path::Path>) -> Option<Vec<std::path::PathBuf>> {
    unsafe extern "system" fn dialog(window: HWND, found: LPARAM) -> i32 {
        let mut class = [0; 20];
        let n = unsafe { GetClassNameW(window, class.as_mut_ptr(), 20) } as usize;
        let is = String::from_utf16_lossy(&class[..n]) == "#32770";
        if is {
            unsafe { *(found as *mut HWND) = window };
        }
        i32::from(!is)
    }
    unsafe extern "system" fn field(window: HWND, found: LPARAM) -> i32 {
        let mut class = [0; 20];
        let n = unsafe { GetClassNameW(window, class.as_mut_ptr(), 20) } as usize;
        let above = unsafe { GetClassNameW(GetParent(window), class[n..].as_mut_ptr(), 20 - n as i32) } as usize;
        let is = String::from_utf16_lossy(&class[..n + above]) == "EditComboBox";
        if is {
            unsafe { *(found as *mut HWND) = window };
        }
        i32::from(!is)
    }
    let (id, thread) = std::sync::mpsc::channel();
    let chooser = std::thread::spawn(move || unsafe {
        assert!(SetThreadDesktop(desktop as HDESK) != 0);
        id.send(GetCurrentThreadId()).unwrap();
        install::choose_files()
    });
    let thread = thread.recv().unwrap();
    let start = Instant::now();
    while !chooser.is_finished() {
        if start.elapsed() > Duration::from_secs(5) {
            return None;
        }
        // The first may come before it is ready; here it never says that it is visible.
        std::thread::sleep(Duration::from_millis(200));
        unsafe {
            let (mut window, mut edit): (HWND, HWND) = (std::ptr::null_mut(), std::ptr::null_mut());
            EnumThreadWindows(thread, Some(dialog), &raw mut window as LPARAM);
            if window.is_null() {
                continue;
            }
            EnumChildWindows(window, Some(field), &raw mut edit as LPARAM);
            if edit.is_null() {
                continue;
            }
            let button = if let Some(name) = name {
                let text: Vec<u16> = name.to_str().unwrap().encode_utf16().chain([0]).collect();
                // It may be closing already, and never answer.
                let mut answer = 0;
                SendMessageTimeoutW(edit, WM_SETTEXT, 0, text.as_ptr() as LPARAM, SMTO_ABORTIFHUNG, 500, &mut answer);
                IDOK
            } else {
                IDCANCEL
            };
            PostMessageW(window, WM_COMMAND, button as usize, 0);
        }
    }
    Some(chooser.join().unwrap())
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

    // Files to send.
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("plan.txt");
    std::fs::write(&file, "x").unwrap();
    // It gives back whole names, even if it was given one with a short form in it.
    let whole = |p: &std::path::Path| std::fs::canonicalize(p).unwrap();
    let chosen = choosing(desktop, Some(&file));
    assert_eq!(chosen.iter().map(|p| whole(p)).collect::<Vec<_>>(), [whole(&file)]);
    assert!(choosing(desktop, None).is_empty());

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
