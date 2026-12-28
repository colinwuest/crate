//! The server program from start to end.

use acre_dummy::{changing_site, endpoint, signer, Dummy};
use acre_proto::{ToClient, ToServer};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn start(folder: &Path) -> Child {
    start_with(Command::new(env!("CARGO_BIN_EXE_crate-server")).arg(folder))
}

fn start_with(command: &mut Command) -> Child {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    // Or the signal to stop would end this test as well.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x200);
    command.spawn().unwrap()
}

/// As a service manager does.
fn stop(child: &Child) {
    #[cfg(unix)]
    assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        assert!(GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) != 0);
    }
}

#[tokio::test]
async fn starts_serves_and_says_goodbye() {
    let folder = std::env::temp_dir().join(format!("crate-program-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("server.toml"), "listen = \"127.0.0.1:0\"\npassword = \"\"\n").unwrap();
    let mut child = start(&folder);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(Result::unwrap);
    assert!(lines.next().unwrap().starts_with("Warning: no password"));
    assert!(lines.next().unwrap().starts_with("CRATE server "));
    let address = lines.next().unwrap().strip_prefix("Listening on UDP ").unwrap().parse().unwrap();
    let ann = Dummy::join(&endpoint().unwrap(), address, "Ann", "").await.unwrap();
    // Found by attacking: the output, normally a file, got names of any length.
    let _long = Dummy::join(&endpoint().unwrap(), address, &"x".repeat(3000), "").await.unwrap();
    assert!(lines.by_ref().take(2).all(|l| l.contains("joined") && l.len() < 100));
    stop(&child);
    let reason = tokio::time::timeout(Duration::from_secs(5), ann.connection.closed()).await.unwrap();
    assert!(format!("{reason:?}").contains("server stopped"), "{reason:?}");
    assert!(child.wait().unwrap().success());
    assert!(lines.any(|l| l == "Shutting down"));
    assert!(folder.join("server-cert.der").exists());

    // Two passwords that are one are no protection.
    std::fs::write(folder.join("server.toml"), "listen = \"127.0.0.1:0\"\npassword = \"x\"\nadmin_password = \"x\"")
        .unwrap();
    let mut child = start(&folder);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(Result::unwrap);
    assert!(lines.next().unwrap().contains("everyone who can join can become an administrator"));
    assert!(lines.any(|l| l.starts_with("Listening")));
    stop(&child);
    child.wait().unwrap();

    // A mistake in the settings is explained.
    std::fs::write(folder.join("server.toml"), "listne = 5").unwrap();
    let output = start(&folder).wait_with_output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("listne"));
    std::fs::remove_dir_all(folder).unwrap();
}

type Sign = Box<dyn Fn(&[u8]) -> Vec<u8>>;

/// A folder with a copy of the server, and a place that offers new versions of it.
struct Place {
    folder: PathBuf,
    program: PathBuf,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    releases: String,
    sign: Sign,
}

impl Place {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("crate-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(format!("crate-server{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(env!("CARGO_BIN_EXE_crate-server"), &program).unwrap();
        let (sign, key) = signer();
        std::fs::write(folder.join("key"), key).unwrap();
        let files = Arc::new(Mutex::new(BTreeMap::new()));
        let releases = changing_site(files.clone());
        Self { folder, program, files, releases, sign: Box::new(sign) }
    }

    fn offer(&self, version: &str, program: Vec<u8>) {
        let name = acre_update::SERVER.unwrap();
        let file = self.folder.join(name);
        std::fs::write(&file, &program).unwrap();
        let text = toml::to_string(&acre_update::describe(version, &[&file]).unwrap()).unwrap().into_bytes();
        std::fs::remove_file(file).unwrap();
        let mut files = self.files.lock().unwrap();
        files.insert("/latest/download/update.toml.sig".into(), (self.sign)(&text));
        files.insert("/latest/download/update.toml".into(), text);
        files.insert(format!("/download/v{version}/{name}"), program);
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.env("CRATE_RELEASES", &self.releases).env("CRATE_RELEASES_KEY", self.folder.join("key"));
        command
    }

    fn update(&self) -> (bool, String) {
        let output = self.command().arg("--update").arg(&self.folder).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned())
    }

    fn leave(self) {
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.folder).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{} is still in use", self.folder.display());
    }
}

/// The server, saying it is another version.
fn build_of(version: &str) -> Vec<u8> {
    let mut program = std::fs::read(env!("CARGO_BIN_EXE_crate-server")).unwrap();
    program.extend(format!("VERSION={version}").bytes());
    program
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_itself_once_the_mission_is_over() {
    let place = Place::new("itself");
    place.offer("999.0.0", build_of("999.0.0"));
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let settings = format!("listen = \"127.0.0.1:{port}\"\npassword = \"x\"\n");
    std::fs::write(place.folder.join("server.toml"), settings).unwrap();
    let mut child = start_with(place.command().arg(&place.folder));
    let (say, mut said) = tokio::sync::mpsc::unbounded_channel();
    let output = child.stdout.take().unwrap();
    std::thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).try_for_each(|l| say.send(l)));
    let mut hear = async |what: &str| loop {
        let line = tokio::time::timeout(Duration::from_secs(30), said.recv()).await;
        let line =
            line.unwrap_or_else(|_| panic!("never said {what}")).unwrap_or_else(|| panic!("ended before {what}"));
        assert!(!line.starts_with("Could not"), "{line}");
        if line.starts_with(what) {
            return;
        }
    };
    let address = ([127, 0, 0, 1], port).into();
    let endpoint = endpoint().unwrap();

    hear(&format!("CRATE server {}", acre_update::CURRENT)).await;
    hear("Listening").await;
    let mut ann = Dummy::join(&endpoint, address, "Ann", "x").await.unwrap();
    ann.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
    hear("CRATE 999.0.0 is ready").await;
    // Much longer than it has to be quiet here.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(ann.connection.close_reason().is_none(), "in the middle of a mission");

    // Two updates in turn, as the second start differs from the first on Windows.
    place.offer("999.0.1", build_of("999.0.1"));
    ann.say(&ToServer::Join { channel: 0, password: String::new() }).await.unwrap();
    let mut told = false;
    while let Ok(message) = ann.hear().await {
        told |= matches!(message, Some(ToClient::Notice(text)) if text.contains("updating"));
    }
    assert!(told);
    for version in ["999.0.0", "999.0.1"] {
        hear(&format!("CRATE server {version}")).await;
        hear("Listening").await;
    }
    let ann = Dummy::join(&endpoint, address, "Ann", "x").await.unwrap();
    assert_eq!(std::fs::read(&place.program).unwrap(), build_of("999.0.1"));

    // Still the process that was started, and it can be stopped as before.
    assert!(child.try_wait().unwrap().is_none());
    stop(&child);
    let reason = tokio::time::timeout(Duration::from_secs(5), ann.connection.closed()).await.unwrap();
    assert!(format!("{reason:?}").contains("server stopped"), "{reason:?}");
    hear("Shutting down").await;
    assert!(child.wait().unwrap().success());
    place.leave();
}

#[test]
fn says_what_it_does_not_install() {
    let place = Place::new("says");
    // One line of what it says, after which it is stopped.
    let said = |settings: &str, what: &str| {
        let settings = format!("listen = \"127.0.0.1:0\"\npassword = \"x\"\n{settings}");
        std::fs::write(place.folder.join("server.toml"), settings).unwrap();
        let mut child = start_with(place.command().arg(&place.folder));
        // Stays open until the end, as the server still says goodbye.
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        let line = lines.find(|l| l.contains(what));
        stop(&child);
        assert!(child.wait().unwrap().success());
        line.unwrap_or_else(|| panic!("never said {what}"))
    };
    let before = std::fs::read(&place.program).unwrap();
    place.offer("999.0.0", b"no program".to_vec());
    said("automatic_updates = false", "CRATE 999.0.0 is available");
    said("", "Could not update: CRATE 999.0.0 does not run here");
    assert_eq!(std::fs::read(&place.program).unwrap(), before);
    place.leave();
}

/// Something is in the way of the new version: it says so once, and tries again.
#[test]
fn an_update_that_failed_is_tried_again() {
    let place = Place::new("again");
    place.offer("999.0.0", build_of("999.0.0"));
    // Windows moves the old program aside, others replace it.
    let obstacle = if cfg!(windows) {
        place.folder.join(format!("crate-server-{}.old", acre_update::CURRENT))
    } else {
        place.program.clone()
    };
    std::fs::write(place.folder.join("server.toml"), "listen = \"127.0.0.1:0\"\npassword = \"x\"\n").unwrap();
    let mut child = start_with(place.command().arg(&place.folder));
    let (say, said) = std::sync::mpsc::channel();
    let output = child.stdout.take().unwrap();
    std::thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).try_for_each(|l| say.send(l)));
    let mut heard = Vec::new();
    let mut hear = |what: &str| {
        while !heard.last().is_some_and(|l: &String| l.contains(what)) {
            heard.push(said.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|_| panic!("no {what}: {heard:?}")));
        }
        heard.push(String::new());
    };
    // It still waits for a moment then.
    hear("is ready");
    if cfg!(unix) {
        std::fs::remove_file(&obstacle).unwrap();
    }
    std::fs::create_dir_all(obstacle.join("full")).unwrap();
    hear("Could not update: replacing");
    hear("is ready");
    hear("is ready");
    std::fs::remove_dir_all(&obstacle).unwrap();
    hear("Restarting as CRATE 999.0.0");
    hear("Listening");
    assert_eq!(heard.iter().filter(|l| l.starts_with("Could not")).count(), 1, "{heard:?}");
    stop(&child);
    assert!(child.wait().unwrap().success());
    place.leave();
}

/// The one it replaces may not have let go of the port yet.
#[test]
fn waits_for_the_port_after_a_restart() {
    let folder = std::env::temp_dir().join(format!("crate-port-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let settings = format!("listen = \"{}\"\npassword = \"x\"\n", port.local_addr().unwrap());
    std::fs::write(folder.join("server.toml"), settings).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_crate-server"));
    // Without that it is an error.
    let output = start_with(command.arg(&folder)).wait_with_output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("listening on"));

    let mut child = start_with(command.env("CRATE_RESTARTED", "1"));
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.next().unwrap().starts_with("CRATE server"));
    std::thread::sleep(Duration::from_millis(500));
    drop(port);
    assert!(lines.next().unwrap().starts_with("Listening"));
    stop(&child);
    assert!(child.wait().unwrap().success());
    drop(lines);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn updates_by_hand() {
    let place = Place::new("by-hand");
    let before = std::fs::read(&place.program).unwrap();
    // Not for this computer, and one that would be offered again and again.
    for (version, program) in [("998.0.0", b"no program".to_vec()), ("998.0.1", build_of("0.0.5"))] {
        place.offer(version, program);
        let (good, said) = place.update();
        assert!(!good && said.contains(&format!("CRATE {version} does not run here")), "{said}");
        assert_eq!(std::fs::read(&place.program).unwrap(), before);
    }
    place.offer("999.0.0", build_of("999.0.0"));
    // Settings the new one does not understand keep the old one.
    std::fs::write(place.folder.join("server.toml"), "listne = 5").unwrap();
    let (good, said) = place.update();
    assert!(!good && said.contains("listne"), "{said}");
    std::fs::remove_file(place.folder.join("server.toml")).unwrap();

    let (good, said) = place.update();
    assert!(good && said.contains("CRATE 999.0.0 is installed"), "{said}");
    assert_eq!(std::fs::read(&place.program).unwrap(), build_of("999.0.0"));
    let (good, said) = place.update();
    assert!(good && said.contains("CRATE server 999.0.0 is the latest"), "{said}");
    let left: Vec<_> = std::fs::read_dir(&place.folder).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|n| n.to_str().unwrap().contains(".new")), "{left:?}");
    place.leave();
}

#[test]
fn explains_its_options() {
    let say = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_crate-server")).args(arguments).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned())
    };
    assert!(matches!(say(&["--help"]), (true, text) if text.contains("--update")));
    assert!(matches!(say(&["--upgrade"]), (false, text) if text.contains("--update")));
    assert!(matches!(say(&["one", "two"]), (false, text) if text.contains("one folder")));
}
