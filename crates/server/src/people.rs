//! Who has written something or been given a role, kept in `people.toml` next to the
//! server's configuration. There are no accounts: people are known by their PC.

use crate::disk::Disk;
use acre_proto::{MachineId, Role};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Known {
    /// Theirs as an author.
    pub number: u64,
    /// The one they had last.
    pub name: String,
    /// Empty for none.
    pub role: String,
    /// Digest of the password they got it with, if so: it ends when that is changed.
    pub password: String,
    pub machines: Vec<MachineId>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct File {
    people: Vec<Known>,
}

#[derive(Default)]
pub(crate) struct People {
    path: Option<PathBuf>,
    known: Vec<Known>,
    last: u64,
}

/// So many without a role. Somebody could make them up.
const MOST: usize = 2000;

pub(crate) fn digest(password: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, password.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl People {
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join("people.toml");
        let mut people = Self::default();
        if path.exists() {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let file: File = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
            people.last = file.people.iter().map(|k| k.number).max().unwrap_or(0);
            people.known = file.people;
        }
        people.path = Some(path);
        Ok(people)
    }

    /// Numbers up to this one belong to others, even if those are not known any more.
    pub fn skip(&mut self, number: u64) {
        self.last = self.last.max(number);
    }

    /// Everything that was known about their PC has to be there. Some part of it can be the
    /// same as another's, which must not be enough to speak in their name.
    fn find(&mut self, machines: &[MachineId]) -> Option<&mut Known> {
        let same = |k: &Known| !k.machines.is_empty() && k.machines.iter().all(|m| machines.contains(m));
        self.known.iter_mut().find(|k| same(k))
    }

    /// Number and place of the role of somebody who comes in.
    pub fn meet(&mut self, machines: &[MachineId], roles: &[(Role, String)]) -> (u64, u8) {
        let everyone = roles.len() as u8 - 1;
        if let Some(k) = self.find(machines) {
            let still = |(r, password): &(Role, String)| {
                !k.role.is_empty() && r.name == k.role && (k.password.is_empty() || k.password == digest(password))
            };
            return (k.number, roles.iter().position(still).map_or(everyone, |i| i as u8));
        }
        self.last += 1;
        (self.last, everyone)
    }

    /// The role of somebody who was here before, if they have one.
    pub fn meet_again(&mut self, machines: &[MachineId], roles: &[(Role, String)]) -> Option<u8> {
        self.find(machines).is_some().then(|| self.meet(machines, roles).1)
    }

    /// Keeps somebody in mind, and with a role that, too. Its password if they got it so.
    pub fn keep(
        &mut self,
        disk: &Disk,
        (number, name): (u64, &str),
        machines: &[MachineId],
        role: Option<(&str, &str)>,
    ) {
        let place = self.known.iter().position(|k| k.number == number);
        let before = place.map(|i| self.known[i].clone());
        let mut k = before.clone().unwrap_or(Known { number, machines: machines.to_vec(), ..Known::default() });
        k.name = name.into();
        if let Some((role, password)) = role {
            k.role = role.into();
            k.password = if password.is_empty() { String::new() } else { digest(password) };
        }
        if before.as_ref() == Some(&k) {
            return;
        }
        match place {
            Some(i) => self.known[i] = k,
            None => self.known.push(k),
        }
        if self.known.iter().filter(|k| k.role.is_empty()).count() > MOST {
            let first = self.known.iter().position(|k| k.role.is_empty()).expect("there are some");
            self.known.remove(first);
        }
        if let Some(path) = &self.path {
            let text = toml::to_string(&File { people: self.known.clone() }).expect("can be written");
            disk.replace(path, text.into_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{roles, Config};

    fn pc(ids: &[u8]) -> Vec<MachineId> {
        ids.iter().map(|m| MachineId([*m; 32])).collect()
    }

    #[test]
    fn people_are_known_by_their_pc() {
        let folder = std::env::temp_dir().join(format!("crate-people-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let config = |password: &str| Config { admin_password: password.into(), ..Config::default() };
        let list = roles::list(&config("boss")).unwrap();
        let disk = Disk::default();
        let mut people = People::load(&folder).unwrap();
        let ann = people.meet(&pc(&[1, 2]), &list);
        assert_eq!((ann, people.meet(&pc(&[1, 2]), &list)), ((1, 1), (2, 1)), "not known yet");
        people.keep(&disk, (1, "Ann"), &pc(&[1, 2]), None);
        people.keep(&disk, (2, "Bob"), &pc(&[3]), Some(("Administrator", "boss")));
        people.keep(&disk, (3, "Cat"), &pc(&[4, 5]), Some(("Administrator", "")));
        disk.flush();
        let mut people = People::load(&folder).unwrap();
        assert_eq!(people.meet(&pc(&[2, 1, 9]), &list), (1, 1));
        assert_eq!(people.meet(&pc(&[3]), &list), (2, 0));
        assert_eq!(people.meet(&pc(&[4, 5]), &list), (3, 0));
        // Not with only a part of it.
        assert_eq!(people.meet(&pc(&[4]), &list), (4, 1));
        assert_eq!(people.meet(&[], &list), (5, 1));
        // A new password ends what the old one gave, but not what others gave.
        let list = roles::list(&config("new")).unwrap();
        assert_eq!((people.meet(&pc(&[3]), &list).1, people.meet(&pc(&[4, 5]), &list).1), (1, 0));
        // Nor does it matter that there is no such role any more.
        assert_eq!(people.meet(&pc(&[4, 5]), &roles::list(&config("")).unwrap()).1, 0);
        people.skip(100);
        assert_eq!(people.meet(&pc(&[7]), &list).0, 101);
        std::fs::write(folder.join("people.toml"), "what").unwrap();
        assert!(People::load(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn made_up_people_do_not_push_out_those_with_a_role() {
        let (disk, mut people) = (Disk::default(), People::default());
        people.keep(&disk, (1, "Ann"), &pc(&[1]), Some(("Zeus", "")));
        (2..MOST as u64 + 10).for_each(|n| people.keep(&disk, (n, "Eve"), &pc(&[2]), None));
        assert_eq!((people.known.len(), people.known[0].name.as_str()), (MOST + 1, "Ann"));
    }
}
