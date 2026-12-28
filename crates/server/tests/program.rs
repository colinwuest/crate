//! The server program from start to end.

use acre_dummy::{endpoint, Dummy};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn start(folder: &std::path::Path) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crate-server"));
    command.arg(folder).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Or the signal to stop would end this test as well.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x200);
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
    let ann = Dummy::join(&endpoint().unwrap(), address, "Ann", "", 0).await.unwrap();
    stop(&child);
    let reason = tokio::time::timeout(Duration::from_secs(5), ann.connection.closed()).await.unwrap();
    assert!(format!("{reason:?}").contains("server stopped"), "{reason:?}");
    assert!(child.wait().unwrap().success());
    assert!(lines.any(|l| l == "Shutting down"));
    assert!(folder.join("server-cert.der").exists());

    // A mistake in the settings is explained.
    std::fs::write(folder.join("server.toml"), "listne = 5").unwrap();
    let output = start(&folder).wait_with_output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("listne"));
    std::fs::remove_dir_all(folder).unwrap();
}
