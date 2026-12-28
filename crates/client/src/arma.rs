//! Which ACRE2 the game has loaded. The mod does not tell; Arma's log does, in lines like
//! `CallExtension loaded: ACRE2Arma (D:\@acre2\ACRE2Arma_x64.dll) [2.15.0.1066]`.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Extensions are loaded early; the log of a long evening has tens of megabytes.
const BEGINNING: u64 = 16 << 20;
/// The log can be switched off. Then the newest is about some other day.
const RECENT: Duration = Duration::from_secs(3600);

pub fn logs() -> Option<PathBuf> {
    Some(Path::new(&std::env::var_os("LOCALAPPDATA")?).join("Arma 3"))
}

pub fn acre_version(logs: &Path) -> Option<String> {
    let is_log = |name: &str| name.starts_with("arma3") && !name.contains("server") && name.ends_with(".rpt");
    let (age, newest) = std::fs::read_dir(logs)
        .ok()?
        .flatten()
        .filter(|e| is_log(&e.file_name().to_string_lossy().to_lowercase()))
        // Not what the folder says, which lags behind while the file is open.
        .filter_map(|e| Some((std::fs::metadata(e.path()).ok()?.modified().ok()?.elapsed().unwrap_or_default(), e)))
        .min_by_key(|(age, _)| *age)?;
    if age > RECENT {
        return None;
    }
    let log = BufReader::new(File::open(newest.path()).ok()?.take(BEGINNING));
    log.split(b'\n').map_while(Result::ok).find_map(|line| version_in(&String::from_utf8_lossy(&line)))
}

fn version_in(line: &str) -> Option<String> {
    let (name, rest) = line.split_once("CallExtension loaded: ")?.1.split_once(" (")?;
    let version = rest.trim_end().strip_suffix(']')?.rsplit_once('[')?.1;
    ["acre", "ACRE2Arma", "ACRE2Steam"].contains(&name).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_log_tells() {
        let dir = std::env::temp_dir().join(format!("crate-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(acre_version(&dir), None);
        let write = |name: &str, version: &str, hours: u64| {
            let text = format!(
                " 5:19:58 Pr\u{e4}fix\r\n 5:19:58 CallExtension loaded: ace (D:\\@ace\\ace_x64.dll) [9.9.9]\r\n \
                 5:19:58 CallExtension loaded: ACRE2Steam (D:\\My [mods] (x)\\ACRE2Steam_x64.dll) [{version}]\r\n"
            );
            std::fs::write(dir.join(name), text).unwrap();
            let file = File::options().write(true).open(dir.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600 * hours)).unwrap();
        };
        write("arma3_x64_2026-12-01_20-00-00.rpt", "2.9.0.1042", 30);
        assert_eq!(acre_version(&dir), None, "from another day");
        write("Arma3_x64_2026-12-28_20-00-00.rpt", "2.14.0.1064", 0);
        write("arma3server_x64_2026-12-28_20-00-01.rpt", "2.13.1.1062", 0);
        assert_eq!(acre_version(&dir).as_deref(), Some("2.14.0.1064"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(acre_version(&dir), None);
        assert!(logs().unwrap().ends_with("Arma 3"));

        assert_eq!(version_in("CallExtension loaded: acre (x.dll) []").as_deref(), Some(""));
        for other in ["", "CallExtension loaded: acre", "CallExtension loaded: acre (x.dll)"] {
            assert_eq!(version_in(other), None);
        }
    }
}
