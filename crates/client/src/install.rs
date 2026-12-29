//! The program is its own installer: under a name with "setup" in it, it copies itself
//! to where the user's programs are. Nothing here needs administrator rights.

use anyhow::{ensure, Context, Result};
use regex_lite::Regex;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_registry::CURRENT_USER;

pub const PROGRAM: &str = "crate-voice.exe";
/// The program before the last update, in use until it has closed.
const OLD: &str = "crate-old";
const TEXTS: [(&str, &str); 2] = [
    ("LICENSE.txt", include_str!("../../../LICENSE")),
    ("THIRD-PARTY.txt", include_str!(concat!(env!("OUT_DIR"), "/third-party.txt"))),
];

pub struct Places {
    pub folder: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    /// What WebView2 keeps for the windows.
    pub window: PathBuf,
    /// Under HKEY_CURRENT_USER; what Windows' list of installed apps shows.
    pub registry: String,
}

impl Places {
    pub fn usual() -> Result<Self> {
        // To try installing without touching the PC; not in what people download.
        #[cfg(debug_assertions)]
        if let Some(root) = std::env::var_os("CRATE_INSTALL_ROOT").map(PathBuf::from) {
            std::fs::create_dir_all(&root)?;
            return Ok(Self {
                folder: root.join("CRATE"),
                start_menu: root.clone(),
                window: root.join("window"),
                desktop: root,
                registry: r"Software\crate-try-out".into(),
            });
        }
        let known = |id| unsafe {
            let path = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None)?;
            let text = path.to_string();
            CoTaskMemFree(Some(path.0 as *const _));
            Ok::<_, anyhow::Error>(PathBuf::from(text?))
        };
        Ok(Self {
            folder: known(&FOLDERID_LocalAppData)?.join("Programs").join("CRATE"),
            start_menu: known(&FOLDERID_Programs)?,
            desktop: known(&FOLDERID_Desktop)?,
            window: crate::gui::folder(),
            registry: r"Software\Microsoft\Windows\CurrentVersion\Uninstall\CRATE".into(),
        })
    }

    pub fn program(&self) -> PathBuf {
        self.folder.join(PROGRAM)
    }

    fn shortcuts(&self) -> [(PathBuf, &str, &str); 3] {
        [
            (self.desktop.join("CRATE.lnk"), "", "Voice chat for Arma 3 with ACRE2"),
            (self.start_menu.join("CRATE.lnk"), "", "Voice chat for Arma 3 with ACRE2"),
            (self.start_menu.join("CRATE test voice.lnk"), "--test-voice", "Try radios and directions alone"),
        ]
    }
}

/// Whether to install, going by the name people download.
pub fn is_setup(program: &Path) -> bool {
    program.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup"))
}

/// Installs or repairs. `source` is the program to install.
pub fn install(places: &Places, source: &Path) -> Result<()> {
    let program = places.program();
    // Being listed comes last, so an attempt that was interrupted does not count.
    let first = !program.exists() || CURRENT_USER.open(&places.registry).is_err();
    std::fs::create_dir_all(&places.folder).with_context(|| format!("creating {}", places.folder.display()))?;
    if !same(source, &program) {
        close_running(&program);
        let new = places.folder.join("crate-new.part");
        // Not a plain copy: that would take along the mark of a downloaded file, and
        // Windows would warn at every start.
        std::fs::write(&new, std::fs::read(source)?).with_context(|| format!("writing {}", new.display()))?;
        replace(&program, &new)?;
    }
    for (name, text) in TEXTS {
        std::fs::write(places.folder.join(name), text)?;
    }
    for (path, arguments, description) in &places.shortcuts() {
        // Who has deleted the one on the desktop does not want it back.
        if first || !path.starts_with(&places.desktop) {
            shortcut(path, places, arguments, description).with_context(|| format!("creating {}", path.display()))?;
        }
    }
    register(places)
}

fn register(places: &Places) -> Result<()> {
    let program = places.program();
    let program = program.display();
    let size = std::fs::metadata(places.program())?.len();
    let key = CURRENT_USER.create(&places.registry)?;
    key.set_string("DisplayName", "CRATE")?;
    key.set_string("DisplayVersion", acre_update::CURRENT)?;
    key.set_string("Publisher", "CRATE contributors")?;
    key.set_string("DisplayIcon", format!("{program},0"))?;
    key.set_string("InstallLocation", places.folder.display().to_string())?;
    key.set_string("UninstallString", format!("\"{program}\" --uninstall"))?;
    key.set_string("QuietUninstallString", format!("\"{program}\" --uninstall --quiet"))?;
    key.set_string("URLInfoAbout", "https://github.com/colinwuest/crate")?;
    key.set_u32("EstimatedSize", (size / 1024) as u32)?;
    key.set_u32("NoModify", 1)?;
    key.set_u32("NoRepair", 1)?;
    Ok(())
}

/// After an update of the installed program, brings along what belongs to it.
pub fn refresh(places: &Places, program: &Path) -> Result<()> {
    if !same(program, &places.program()) {
        return Ok(());
    }
    let known = CURRENT_USER.open(&places.registry).and_then(|k| k.get_string("DisplayVersion"));
    if known.is_ok_and(|v| v == acre_update::CURRENT) {
        return Ok(());
    }
    install(places, program)
}

/// Settings stay, in case CRATE comes back.
pub fn uninstall(places: &Places) -> Result<()> {
    let program = places.program();
    close_running(&program);
    for (path, ..) in &places.shortcuts() {
        let _ = std::fs::remove_file(path);
    }
    let _ = CURRENT_USER.remove_tree(&places.registry);
    // Its processes end a little after ours.
    let end = Instant::now() + Duration::from_secs(5);
    while places.window.exists() && std::fs::remove_dir_all(&places.window).is_err() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    // This may be the very program running, which cannot be deleted, but moved.
    if program.exists() && std::fs::remove_file(&program).is_err() {
        let away = std::env::temp_dir().join(format!("{OLD}-{}.exe", std::process::id()));
        std::fs::rename(&program, away).context("CRATE is still in use")?;
    }
    remove_leftovers(&program);
    for (name, _) in TEXTS {
        let _ = std::fs::remove_file(places.folder.join(name));
    }
    // Only if it is empty: anything else in there is not ours.
    let _ = std::fs::remove_dir(&places.folder);
    Ok(())
}

/// Puts `new` in the place of `program`, which may be running.
pub fn replace(program: &Path, new: &Path) -> Result<()> {
    remove_leftovers(program);
    let old = program.with_file_name(format!("{OLD}-{}.exe", std::process::id()));
    let had = program.exists();
    if had {
        std::fs::rename(program, &old).with_context(|| format!("replacing {}", program.display()))?;
    }
    if let Err(e) = std::fs::rename(new, program) {
        if had {
            let _ = std::fs::rename(&old, program);
        }
        return Err(e).with_context(|| format!("replacing {}", program.display()));
    }
    let _ = std::fs::remove_file(old);
    Ok(())
}

/// Deletes programs from before earlier updates, once they have closed.
pub fn remove_leftovers(program: &Path) {
    let Some(entries) = program.parent().and_then(|f| std::fs::read_dir(f).ok()) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{OLD}-")) && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn same(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn shortcut(path: &Path, places: &Places, arguments: &str, description: &str) -> Result<()> {
    let text = |s: &OsStr| HSTRING::from(s);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&text(places.program().as_os_str()))?;
        link.SetArguments(&HSTRING::from(arguments))?;
        link.SetDescription(&HSTRING::from(description))?;
        link.SetWorkingDirectory(&text(places.folder.as_os_str()))?;
        link.cast::<IPersistFile>()?.Save(&text(path.as_os_str()), true)?;
    }
    Ok(())
}

/// Of the window: also says where one is, unless that is called the same as the program.
pub fn title(server: Option<&str>) -> String {
    match server.map(acre_proto::tidy_name) {
        Some(name) if !name.is_empty() && !name.eq_ignore_ascii_case("CRATE") => format!("CRATE - {name}"),
        _ => "CRATE".into(),
    }
}

/// What `title` makes, for any server.
const TITLE: &str = "^CRATE( - .+)?$";

/// Asks windows of `program` to close, and waits a little for it.
pub fn close_running(program: &Path) {
    let end = Instant::now() + Duration::from_secs(5);
    let mut processes = Vec::new();
    // More than once, as one that is only just opening does not listen yet.
    while Instant::now() < end {
        let windows = windows_of(program);
        if windows.is_empty() {
            break;
        }
        for (window, process) in windows {
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            wait_for(process, Duration::from_millis(300));
            processes.push(process);
        }
    }
    // The window goes before the program does.
    processes.into_iter().for_each(|p| wait_for(p, end.saturating_duration_since(Instant::now())));
}

/// Brings the window of the program to the front if it is running already.
pub fn show_running(program: &Path) -> bool {
    let windows = windows_of(program);
    if let Some((window, _)) = windows.first() {
        unsafe {
            if IsIconic(*window).as_bool() {
                let _ = ShowWindow(*window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(*window);
        }
    }
    !windows.is_empty()
}

/// All of them that are not our own, and their processes.
fn windows_of(program: &Path) -> Vec<(HWND, u32)> {
    let ours = Regex::new(TITLE).expect("a valid constant");
    let mut found = Vec::new();
    unsafe {
        let mut window = HWND::default();
        while let Ok(next) = FindWindowExW(None, Some(window), PCWSTR::null(), PCWSTR::null()) {
            window = next;
            let mut title = [0u16; 512];
            let length = GetWindowTextW(window, &mut title) as usize;
            if !ours.is_match(&String::from_utf16_lossy(&title[..length])) {
                continue;
            }
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            if process != std::process::id() && program_of(process).is_some_and(|p| same(&p, program)) {
                found.push((window, process));
            }
        }
    }
    found
}

fn program_of(process: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut name = [0u16; 1024];
        let mut length = name.len() as u32;
        let result = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        result.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&name[..length as usize])))
    }
}

/// Until the process has ended, at most `limit`.
pub fn wait_for(process: u32, limit: Duration) {
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, process) {
            WaitForSingleObject(handle, limit.as_millis() as u32);
            let _ = CloseHandle(handle);
        }
    }
}

/// A question or a message, for when there is no window to put it in.
pub fn ask(text: &str) -> bool {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("CRATE"), MB_YESNO | MB_ICONQUESTION) == IDYES }
}

pub fn tell(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("CRATE"), MB_OK | MB_ICONINFORMATION) };
}

/// Nearly every Windows has it. Without it there is no window to say so in.
pub fn missing_webview() {
    const PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/consumer/";
    if ask("CRATE needs WebView2 from Microsoft, which this PC does not have.\n\nOpen the page to download it from?") {
        open_page(PAGE);
    }
}

/// Where files from the internet go.
pub fn downloads() -> PathBuf {
    let found = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok().and_then(|path| {
            let text = path.to_string().ok();
            CoTaskMemFree(Some(path.0.cast()));
            text
        })
    };
    found.map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Asks for files, in the usual window for that.
pub fn choose_files() -> Vec<PathBuf> {
    let ask = || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        // In front of our own window. Any other would not be usable meanwhile.
        let (front, mut program) = (GetForegroundWindow(), 0);
        GetWindowThreadProcessId(front, Some(&mut program));
        dialog.Show((program == std::process::id()).then_some(front))?;
        let chosen = dialog.GetResults()?;
        let mut files = Vec::new();
        for i in 0..chosen.GetCount()? {
            let path = chosen.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            files.extend(path.to_string().map(PathBuf::from));
            CoTaskMemFree(Some(path.0.cast()));
        }
        windows::core::Result::Ok(files)
    };
    // An error means that nothing was chosen, too.
    ask().unwrap_or_default()
}

/// Shows a file in its folder, without opening it.
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    // No name on Windows has a quote in it.
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// In the browser.
pub fn open_page(address: &str) {
    let nothing = PCWSTR::null();
    unsafe { ShellExecuteW(None, nothing, &HSTRING::from(address), nothing, nothing, SW_SHOWNORMAL) };
}

pub fn start(program: &Path, arguments: &[&str]) -> Result<()> {
    ensure!(program.exists(), "{} is missing", program.display());
    std::process::Command::new(program).args(arguments).spawn().context("starting CRATE")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_recognised() {
        let ours = Regex::new(TITLE).unwrap();
        assert_eq!(title(Some("Example Group")), "CRATE - Example Group");
        for same in [None, Some("CRATE"), Some("Crate"), Some(" "), Some("\u{200b}")] {
            assert_eq!(title(same), "CRATE");
        }
        for server in [None, Some("Example Group"), Some("Überall - (1)")] {
            assert!(ours.is_match(&title(server)), "{server:?}");
        }
        for other in ["", "CRATE Setup", "CRATE test voice", "My CRATE", "CRATES", "CRATE - "] {
            assert!(!ours.is_match(other), "{other}");
        }
    }

    #[test]
    fn names_that_install() {
        for name in ["CRATE-Setup.exe", "crate-setup (1).exe", r"C:\Downloads\CRATE-Setup-2.exe"] {
            assert!(is_setup(Path::new(name)), "{name}");
        }
        for name in ["crate-voice.exe", r"C:\Setup\crate-voice.exe"] {
            assert!(!is_setup(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn comes_and_goes_without_a_trace() {
        let root = std::env::temp_dir().join(format!("crate-install-{}", std::process::id()));
        let registry = format!(r"Software\crate-test-{}", std::process::id());
        let [desktop, start_menu] = ["desktop", "menu"].map(|n| root.join(n));
        let window = root.join("window");
        std::fs::create_dir_all(&window).unwrap();
        let places = Places { folder: root.join("CRATE"), start_menu, desktop, window, registry };
        std::fs::create_dir_all(&places.desktop).unwrap();
        std::fs::create_dir_all(&places.start_menu).unwrap();
        // Any program will do; this one ends at once.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let source = root.join("CRATE-Setup.exe");
        std::fs::copy(system.join("where.exe"), &source).unwrap();
        // The mark browsers put on downloads.
        let mark = |p: &Path| PathBuf::from(format!("{}:Zone.Identifier", p.display()));
        std::fs::write(mark(&source), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();

        install(&places, &source).unwrap();
        let program = places.program();
        assert_eq!(std::fs::read(&program).unwrap(), std::fs::read(&source).unwrap());
        assert!(mark(&source).exists() && !mark(&program).exists());
        assert!(places.shortcuts().iter().all(|(p, ..)| p.exists()));
        let version = || CURRENT_USER.open(&places.registry).and_then(|k| k.get_string("DisplayVersion"));
        assert_eq!(version().unwrap(), acre_update::CURRENT);

        // Again, over a running copy, without the desktop's shortcut.
        std::fs::remove_file(&places.shortcuts()[0].0).unwrap();
        std::fs::remove_file(&program).unwrap();
        std::fs::copy(system.join("ping.exe"), &program).unwrap();
        let mut running = std::process::Command::new(&program)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        install(&places, &source).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), std::fs::read(&source).unwrap());
        assert!(!places.shortcuts()[0].0.exists());
        assert!(running.try_wait().unwrap().is_none());
        running.kill().unwrap();
        running.wait().unwrap();

        // The first attempt was interrupted.
        CURRENT_USER.remove_tree(&places.registry).unwrap();
        install(&places, &source).unwrap();
        assert!(places.shortcuts().iter().all(|(p, ..)| p.exists()));

        // An update leaves the registry to the new program.
        CURRENT_USER.create(&places.registry).unwrap().set_string("DisplayVersion", "0.0.1").unwrap();
        refresh(&places, &source).unwrap();
        assert_eq!(version().unwrap(), "0.0.1", "not the installed program");
        refresh(&places, &program).unwrap();
        assert_eq!(version().unwrap(), acre_update::CURRENT);

        // Files that are not ours stay.
        let foreign = places.folder.join("notes.txt");
        std::fs::write(&foreign, "mine").unwrap();
        uninstall(&places).unwrap();
        assert_eq!(std::fs::read_dir(&places.folder).unwrap().count(), 1);
        assert!(foreign.exists());
        std::fs::remove_file(foreign).unwrap();
        uninstall(&places).unwrap();
        assert!(!places.folder.exists());
        assert!(places.shortcuts().iter().all(|(p, ..)| !p.exists()));
        assert!(version().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_usual_places_are_the_users_own() {
        let places = Places::usual().unwrap();
        assert!(places.folder.ends_with(r"Programs\CRATE"), "{}", places.folder.display());
        assert!(places.start_menu.is_dir() && places.desktop.is_dir());
        assert!(places.program().ends_with(PROGRAM));
    }

    #[test]
    fn a_failed_replacement_changes_nothing() {
        let folder = std::env::temp_dir().join(format!("crate-replace-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(PROGRAM);
        std::fs::write(&program, "old").unwrap();
        assert!(replace(&program, &folder.join("missing")).is_err());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "old");
        assert!(replace(&folder.join("nothing yet"), &folder.join("missing")).is_err());
        assert!(start(&folder.join("missing"), &[]).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn waits_for_programs_to_end() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let begin = Instant::now();
        wait_for(child.id(), Duration::from_millis(200));
        assert!(begin.elapsed() >= Duration::from_millis(190));
        assert!(program_of(child.id()).unwrap().to_string_lossy().to_lowercase().ends_with("ping.exe"));
        child.kill().unwrap();
        wait_for(child.id(), Duration::from_secs(20));
        child.wait().unwrap();
        // There is none with that number.
        wait_for(u32::MAX, Duration::from_secs(20));
        assert!(begin.elapsed() < Duration::from_secs(10));
        assert!(begin.elapsed() < Duration::from_secs(10));
        assert_eq!(program_of(0), None);
    }
}
