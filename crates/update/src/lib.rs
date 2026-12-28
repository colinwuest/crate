//! Finds, checks and downloads new versions.
//!
//! Each release on GitHub has an `update.toml` naming its version and the size and
//! SHA-256 of its files, and `update.toml.sig`, its Ed25519 signature. Nothing is
//! believed or kept without that signature, wherever it came from.

use anyhow::{bail, ensure, Context, Result};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// The version of this program.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The client, which installs itself.
pub const SETUP: &str = "CRATE-Setup.exe";
/// The bare server for this kind of computer, if there is one.
pub const SERVER: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("crate-server-windows.exe")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("crate-server-linux")
} else {
    None
};
pub const RELEASES: &str = "https://github.com/colinwuest/crate/releases";
/// Its other half signs releases, and is a secret of the repository.
const KEY: &str = "7c3786878579ae74c1970442ade3e6fa64f0f0fe32a088fcde8ebc0e380d6cee";

/// Three numbers. Pre-releases are not offered as updates.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<u32> = text.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        parts.try_into().ok().map(Self)
    }

    /// Of the running program.
    pub fn current() -> Self {
        // Tests write another version behind the end of the program.
        #[cfg(debug_assertions)]
        {
            let program = std::env::current_exe().and_then(std::fs::read).unwrap_or_default();
            let end = String::from_utf8_lossy(&program[program.len().saturating_sub(20)..]).into_owned();
            if let Some(version) = end.split_once("VERSION=").and_then(|(_, v)| Self::parse(v)) {
                return version;
            }
        }
        Self::parse(CURRENT).expect("the workspace has a plain version")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0[0], self.0[1], self.0[2])
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct File {
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Release {
    pub version: String,
    pub files: BTreeMap<String, File>,
}

impl Release {
    /// Reads `update.toml` if it was signed with `key`.
    pub fn open(text: &[u8], seal: &[u8], key: &[u8]) -> Result<Self> {
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(text, seal)
            .map_err(|_| anyhow::anyhow!("the update is not signed by CRATE's author"))?;
        let release: Self = toml::from_str(std::str::from_utf8(text)?)?;
        release.version()?;
        Ok(release)
    }

    pub fn version(&self) -> Result<Version> {
        Version::parse(&self.version).context("unexpected version")
    }
}

/// Where releases are, and whose signature counts.
pub struct Source {
    pub releases: String,
    pub key: Vec<u8>,
}

impl Default for Source {
    fn default() -> Self {
        Self { releases: RELEASES.into(), key: unhex(KEY).expect("a valid constant") }
    }
}

impl Source {
    /// Where the running program looks. `None` for one that is being worked on, which
    /// would replace itself with the last release; but tests bring releases of their own.
    pub fn usual() -> Result<Option<Self>> {
        #[cfg(debug_assertions)]
        {
            let Ok(releases) = std::env::var("CRATE_RELEASES") else { return Ok(None) };
            let key = std::fs::read(std::env::var("CRATE_RELEASES_KEY")?)?;
            Ok(Some(Self { releases, key }))
        }
        #[cfg(not(debug_assertions))]
        Ok(Some(Self::default()))
    }

    /// The latest release, if it is newer than `than`.
    pub fn newer(&self, than: Version) -> Result<Option<Release>> {
        let fetch = |name: &str| -> Result<Vec<u8>> {
            let url = format!("{}/latest/download/{name}", self.releases);
            let mut answer = agent(30).get(&url).call().context("looking for updates")?;
            Ok(answer.body_mut().with_config().limit(64 * 1024).read_to_vec()?)
        };
        let text = fetch("update.toml")?;
        let release = Release::open(&text, &fetch("update.toml.sig")?, &self.key)?;
        Ok(if release.version()? > than { Some(release) } else { None })
    }

    /// Downloads a file of the release to `target`, which exists afterwards only if
    /// it is exactly what was signed.
    pub fn download(&self, release: &Release, name: &str, target: &Path) -> Result<()> {
        let expected = release.files.get(name).with_context(|| format!("the release has no {name}"))?;
        let url = format!("{}/download/v{}/{name}", self.releases, release.version()?);
        let answer = agent(30 * 60).get(&url).call().context("downloading the update")?;
        let mut from = answer.into_body().into_reader().take(expected.size + 1);
        let partial = target.with_extension("part");
        let result = (|| {
            let mut to = std::fs::File::create(&partial).with_context(|| format!("writing {}", partial.display()))?;
            let (mut hash, mut size) = (digest::Context::new(&digest::SHA256), 0);
            let mut buffer = vec![0; 64 * 1024];
            loop {
                let n = from.read(&mut buffer).context("downloading the update")?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
                to.write_all(&buffer[..n])?;
                size += n as u64;
            }
            to.sync_all()?;
            if size != expected.size || hash.finish().as_ref() != unhex(&expected.sha256).unwrap_or_default() {
                bail!("the download is damaged");
            }
            Ok(())
        })();
        if result.is_ok() {
            std::fs::rename(&partial, target)?;
        } else {
            let _ = std::fs::remove_file(&partial);
        }
        result
    }
}

fn agent(seconds: u64) -> ureq::Agent {
    // The version is enough for GitHub to know about us.
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .user_agent(format!("CRATE/{CURRENT}"));
    config.build().into()
}

/// Describes the files for a new release.
pub fn describe(version: &str, files: &[&Path]) -> Result<Release> {
    ensure!(Version::parse(version).is_some(), "versions are three numbers");
    let files = files.iter().map(|path| {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let sha256 = digest::digest(&digest::SHA256, &data).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let name = path.file_name().and_then(|n| n.to_str()).context("odd file name")?;
        Ok((name.to_owned(), File { size: data.len() as u64, sha256 }))
    });
    Ok(Release { version: version.into(), files: files.collect::<Result<_>>()? })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let pairs = digits.chunks(2).map(|p| <[u8; 2]>::try_from(p).ok().map(|[a, b]| a << 4 | b));
    pairs.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    fn keys() -> signature::Ed25519KeyPair {
        let random = ring::rand::SystemRandom::new();
        let document = signature::Ed25519KeyPair::generate_pkcs8(&random).unwrap();
        signature::Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap()
    }

    #[test]
    fn versions() {
        let v = |s| Version::parse(s);
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.0"));
        assert_eq!(v("0.1.0").unwrap().to_string(), "0.1.0");
        for bad in ["", "1", "1.2", "1.2.3.4", "1.2.3-beta", "1.2.x", "v1.2.3", "../.."] {
            assert_eq!(v(bad), None, "{bad}");
        }
        assert_eq!(Source::default().key.len(), 32);
        Version::current();
    }

    #[test]
    fn only_what_was_signed_gets_in() {
        let folder = std::env::temp_dir().join(format!("crate-update-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(SETUP);
        std::fs::write(&program, vec![7; 200_000]).unwrap();
        let release = describe("0.2.0", &[&program]).unwrap();
        let text = toml::to_string(&release).unwrap().into_bytes();
        let ours = keys();
        let seal = ours.sign(&text).as_ref().to_vec();
        let site = |text: &[u8], seal: &[u8], program: Vec<u8>| Source {
            releases: acre_dummy::site(BTreeMap::from([
                ("/latest/download/update.toml".into(), text.to_vec()),
                ("/latest/download/update.toml.sig".into(), seal.to_vec()),
                (format!("/download/v0.2.0/{SETUP}"), program),
            ])),
            key: ours.public_key().as_ref().to_vec(),
        };
        let at = |v| Version::parse(v).unwrap();
        let target = folder.join("new.exe");

        let good = site(&text, &seal, vec![7; 200_000]);
        assert_eq!(good.newer(at("0.1.0")).unwrap(), Some(release.clone()));
        assert_eq!(good.newer(at("0.2.0")).unwrap(), None);
        assert_eq!(good.newer(at("0.3.0")).unwrap(), None, "never backwards");
        good.download(&release, SETUP, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), vec![7; 200_000]);
        std::fs::remove_file(&target).unwrap();

        // Altered, too long, cut short.
        let mut altered = vec![7; 200_000];
        altered[100_000] = 8;
        for bad in [altered, vec![7; 200_001], vec![7; 1000]] {
            assert!(site(&text, &seal, bad).download(&release, SETUP, &target).is_err());
            assert!(!target.exists() && !target.with_extension("part").exists());
        }

        // Somebody else's signature, and a changed description under ours.
        assert!(site(&text, keys().sign(&text).as_ref(), vec![]).newer(at("0.1.0")).is_err());
        let changed = String::from_utf8(text).unwrap().replace("0.2.0", "0.9.0").into_bytes();
        assert!(site(&changed, &seal, vec![]).newer(at("0.1.0")).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
