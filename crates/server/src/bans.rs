//! Who may not come in, kept in `bans.toml` next to the server's configuration.

use crate::write_private;
use acre_proto::{Ban, MachineId};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Entry {
    pub name: String,
    pub by: String,
    pub reason: String,
    pub date: String,
    pub machines: Vec<MachineId>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct File {
    bans: Vec<Entry>,
}

#[derive(Default)]
pub(crate) struct Bans {
    /// Without one they last until the server ends.
    path: Option<PathBuf>,
    /// With numbers that are not used again.
    entries: Vec<(u32, Entry)>,
    last: u32,
}

/// So that the list always fits into a message.
const SHOWN: usize = 200;

impl Bans {
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join("bans.toml");
        let mut bans = Self::default();
        if path.exists() {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let file: File = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
            file.bans.into_iter().for_each(|e| bans.insert(e));
        }
        bans.path = Some(path);
        Ok(bans)
    }

    fn insert(&mut self, entry: Entry) {
        self.last += 1;
        self.entries.push((self.last, entry));
    }

    pub fn find(&self, machines: &[MachineId]) -> Option<&Entry> {
        self.entries.iter().map(|(_, e)| e).find(|e| e.machines.iter().any(|m| machines.contains(m)))
    }

    /// It is in effect even if it could not be saved.
    pub fn add(&mut self, mut entry: Entry) -> Result<()> {
        entry.date = date(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs());
        self.insert(entry);
        self.save()
    }

    pub fn lift(&mut self, number: u32) -> Result<Option<Entry>> {
        let Some(i) = self.entries.iter().position(|(n, _)| *n == number) else { return Ok(None) };
        let (_, entry) = self.entries.remove(i);
        self.save()?;
        Ok(Some(entry))
    }

    /// The latest first.
    pub fn list(&self) -> Vec<Ban> {
        let shown = self.entries.iter().rev().take(SHOWN).cloned();
        shown.map(|(number, Entry { name, by, reason, date, .. })| Ban { number, name, by, reason, date }).collect()
    }

    fn save(&self) -> Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let file = File { bans: self.entries.iter().map(|(_, e)| e.clone()).collect() };
        // Whole or not at all.
        let new = path.with_extension("new");
        let _ = std::fs::remove_file(&new);
        write_private(&new, toml::to_string_pretty(&file)?.as_bytes())?;
        std::fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
    }
}

/// Year, month and day of a time in seconds since 1970, in UTC.
fn date(seconds: u64) -> String {
    // Counted from a 1 March, so that the day a leap year adds comes last.
    let days = seconds / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (d, m) = (day - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    format!("{:04}-{m:02}-{d:02}", year + era * 400 + u64::from(m <= 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (seconds, expected) in [
            (0, "1970-01-01"),
            (951_782_400, "2000-02-29"),
            (1_709_251_199, "2024-02-29"),
            (1_709_251_200, "2024-03-01"),
            (1_798_761_599, "2026-12-31"),
            (4_107_542_400, "2100-03-01"),
        ] {
            assert_eq!(date(seconds), expected);
        }
    }

    #[test]
    fn bans_are_kept() {
        let folder = std::env::temp_dir().join(format!("crate-bans-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let entry = |name: &str, machines: &[u8]| Entry {
            name: name.into(),
            machines: machines.iter().map(|m| MachineId([*m; 32])).collect(),
            ..Entry::default()
        };
        let mut bans = Bans::load(&folder).unwrap();
        assert!(bans.list().is_empty());
        bans.add(entry("Eve", &[1, 2])).unwrap();
        bans.add(entry("Mallory", &[3])).unwrap();
        let mut bans = Bans::load(&folder).unwrap();
        // One thing in common is enough.
        assert_eq!(bans.find(&[MachineId([9; 32]), MachineId([2; 32])]).unwrap().name, "Eve");
        assert!(bans.find(&[MachineId([9; 32])]).is_none() && bans.find(&[]).is_none());
        let list = bans.list();
        assert_eq!((list[0].name.as_str(), list[1].name.as_str(), list[0].date.len()), ("Mallory", "Eve", 10));
        assert_eq!(bans.lift(list[1].number).unwrap().unwrap().name, "Eve");
        assert!(bans.lift(list[1].number).unwrap().is_none());
        assert_eq!(Bans::load(&folder).unwrap().list().len(), 1);

        // Rather no server than one that lets everybody in.
        std::fs::write(folder.join("bans.toml"), "bans = 5").unwrap();
        assert!(Bans::load(&folder).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(bans.add(entry("Trent", &[4])).is_err());
        assert!(bans.find(&[MachineId([4; 32])]).is_some());
    }
}
