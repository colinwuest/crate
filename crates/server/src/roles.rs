//! What people may do: roles from the configuration, and who has which.

use crate::{same_password, Config};
use acre_proto::{tidy_name, Rights, Role};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

/// What is not set is as for everyone.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RoleConfig {
    pub name: String,
    /// Of their names, such as "#e0a030".
    pub color: String,
    /// Gives the role to those who enter it; empty if only others can give it.
    pub password: String,
    pub voice_activation: Option<bool>,
    pub reactions: Option<bool>,
    pub image_previews: Option<bool>,
    /// Largest file they can send; 0 for none.
    pub file_size_mb: Option<u32>,
    pub kick: bool,
    pub ban: bool,
    /// Those of others.
    pub delete_messages: bool,
    /// Up to their own.
    pub give_roles: bool,
}

/// The role that comes with `admin_password`.
const ADMINISTRATOR: &str = "Administrator";

fn color(text: &str) -> Result<Option<[u8; 3]>> {
    if text.is_empty() {
        return Ok(None);
    }
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
    let digits = digits.with_context(|| format!("\"{text}\" is not a color such as \"#e0a030\""))?;
    let part = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).expect("digits");
    Ok(Some([part(0), part(2), part(4)]))
}

/// The highest first, and last what everyone has. With the passwords for them.
pub(crate) fn list(config: &Config) -> Result<Vec<(Role, String)>> {
    let bytes = |mb: u32| if config.files && config.chat { u64::from(mb) << 20 } else { 0 };
    let everyone = Rights {
        voice_activation: config.voice_activation,
        reactions: config.reactions,
        image_previews: config.image_previews,
        file_bytes: bytes(config.file_size_mb),
        ..Rights::default()
    };
    let all = Rights { kick: true, ban: true, delete_messages: true, give_roles: true, ..everyone };
    let mut list = Vec::new();
    if !config.admin_password.is_empty() {
        list.push((Role { name: ADMINISTRATOR.into(), color: None, rights: all }, config.admin_password.clone()));
    }
    for r in &config.roles {
        let name = tidy_name(&r.name);
        ensure!(!name.is_empty(), "every role needs a name");
        if list.iter().any(|(o, _)| o.name.to_lowercase() == name.to_lowercase()) {
            let why = if name.to_lowercase() == ADMINISTRATOR.to_lowercase() {
                "; admin_password makes one with this name"
            } else {
                ""
            };
            bail!("there is more than one role called \"{name}\"{why}");
        }
        let rights = Rights {
            voice_activation: r.voice_activation.unwrap_or(everyone.voice_activation),
            reactions: r.reactions.unwrap_or(everyone.reactions),
            image_previews: r.image_previews.unwrap_or(everyone.image_previews),
            file_bytes: r.file_size_mb.map_or(everyone.file_bytes, bytes),
            kick: r.kick,
            ban: r.ban,
            delete_messages: r.delete_messages,
            give_roles: r.give_roles,
        };
        let color = color(&r.color).with_context(|| format!("in the role \"{name}\""))?;
        list.push((Role { name, color, rights }, r.password.clone()));
    }
    ensure!(list.len() < 100, "that are too many roles");
    list.push((Role { name: String::new(), color: None, rights: everyone }, String::new()));
    Ok(list)
}

/// The highest role this is the password for. Takes as long for a wrong one.
pub(crate) fn for_password(roles: &[(Role, String)], password: &str) -> Option<u8> {
    let right = roles.iter().map(|(_, p)| same_password(password, p) && !p.is_empty());
    right.enumerate().fold(None, |found, (i, right)| found.or(right.then_some(i as u8)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(text: &str) -> Result<Vec<(Role, String)>, String> {
        list(&toml::from_str(text).unwrap()).map_err(|e| format!("{e:#}"))
    }

    #[test]
    fn roles_say_what_differs_from_everyone() {
        let list = roles(
            r##"
            admin_password = "boss"
            voice_activation = false
            file_size_mb = 5

            [[roles]]
            name = "Zeus"
            color = "#e0a030"
            password = "olympus"
            voice_activation = true
            file_size_mb = 500
            kick = true

            [[roles]]
            name = "Guest"
            reactions = false
            image_previews = false
            file_size_mb = 0
            "##,
        )
        .unwrap();
        let names: Vec<_> = list.iter().map(|(r, _)| r.name.as_str()).collect();
        assert_eq!(names, ["Administrator", "Zeus", "Guest", ""]);
        let [admin, zeus, guest, everyone] = [0, 1, 2, 3].map(|i: usize| list[i].0.rights);
        assert!(admin.ban && admin.give_roles && !admin.voice_activation);
        assert_eq!(list[1].0.color, Some([0xe0, 0xa0, 0x30]));
        assert!(zeus.voice_activation && zeus.kick && !zeus.ban && zeus.reactions);
        assert_eq!((zeus.file_bytes, guest.file_bytes, everyone.file_bytes), (500 << 20, 0, 5 << 20));
        assert!(!guest.reactions && !guest.image_previews && everyone.reactions && !everyone.kick);
        let found = ["olympus", "boss", "", "Boss"].map(|p| for_password(&list, p));
        assert_eq!(found, [Some(1), Some(0), None, None]);
        assert!(roles("files = false\n[[roles]]\nname = \"A\"\nfile_size_mb = 9").unwrap()[0].0.rights.file_bytes == 0);
    }

    #[test]
    fn mistakes_in_roles_are_found() {
        for (text, problem) in [
            ("[[roles]]\ncolor = \"#ffffff\"", "every role needs a name"),
            ("[[roles]]\nname = \"A\"\n[[roles]]\nname = \"a\"", "more than one role called \"a\""),
            ("admin_password = \"x\"\n[[roles]]\nname = \"administrator\"", "admin_password makes one"),
            ("[[roles]]\nname = \"A\"\ncolor = \"red\"", "in the role \"A\": \"red\" is not a color"),
            ("[[roles]]\nname = \"A\"\ncolor = \"#ääa\"", "is not a color"),
            ("[[roles]]\nname = \"N\"\n", ""),
        ] {
            let result = roles(text);
            if problem.is_empty() {
                assert!(result.is_ok());
            } else {
                assert!(result.as_ref().is_err_and(|e| e.contains(problem)), "{result:?}");
            }
        }
        let many: String = (0..120).map(|i| format!("[[roles]]\nname = \"N{i}\"\n")).collect();
        assert!(roles(&many).unwrap_err().contains("too many"));
    }
}
