use crate::country::Shown;
#[cfg(windows)]
use crate::gui::Place;
use acre_core::Settings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    #[default]
    PushToTalk,
    Voice,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub name: String,
    pub server: String,
    pub password: String,
    pub connect_on_start: bool,

    /// Device ids; `None` follows the Windows default.
    pub microphone: Option<String>,
    pub speakers: Option<String>,
    /// Even out the microphone's volume; `microphone_gain` applies only without this.
    pub automatic_gain: bool,
    pub microphone_gain: f32,
    pub volume: f32,
    pub noise_suppression: bool,
    /// For speakers instead of a headset. Off, as it delays the voice by 10 ms.
    pub echo_cancellation: bool,
    pub activation: Activation,
    /// How sure the detector must be that it hears speech, 0 to 1.
    pub voice_threshold: f32,

    /// Windows virtual-key codes.
    pub talk_key: Option<u16>,
    pub mute_microphone_key: Option<u16>,
    pub mute_sound_key: Option<u16>,

    /// Move to the ACRE channel while Arma is connected. Ours alone: the mod has a
    /// similar option, but the game would overwrite the user's choice with it.
    pub follow_game: bool,

    // ACRE's own settings; the mod overrides the volumes from the game's options.
    pub acre_global_volume: f32,
    pub acre_premix_volume: f32,
    pub acre_disable_unmute: bool,
    pub acre_disable_radio_noise: bool,

    /// Look for new versions and download them.
    pub automatic_updates: bool,

    /// Whose flag others see next to our name.
    pub country: Shown,

    /// Show the chat beside the channels in a wide window.
    pub chat_beside: bool,

    /// Where the window was when it was last closed.
    #[cfg(windows)]
    pub window: Option<Place>,

    /// Playback volume of individual people, by name.
    pub people: BTreeMap<String, f32>,
    /// Server address to certificate fingerprint, remembered on first contact.
    pub known_servers: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: String::new(),
            server: String::new(),
            password: String::new(),
            connect_on_start: false,
            microphone: None,
            speakers: None,
            automatic_gain: true,
            microphone_gain: 1.0,
            volume: 1.0,
            noise_suppression: true,
            echo_cancellation: false,
            activation: Activation::PushToTalk,
            voice_threshold: 0.6,
            talk_key: None,
            mute_microphone_key: None,
            mute_sound_key: None,
            acre_global_volume: 1.0,
            acre_premix_volume: 1.0,
            acre_disable_unmute: false,
            acre_disable_radio_noise: false,
            follow_game: true,
            automatic_updates: true,
            country: Shown::default(),
            chat_beside: true,
            #[cfg(windows)]
            window: None,
            people: BTreeMap::new(),
            known_servers: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn folder() -> PathBuf {
        std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from).join("crate-voice")
    }

    /// The folder, filled from the one used under the program's former name if this is
    /// the first start since. The old one is left as it is.
    pub fn prepare_folder() -> PathBuf {
        let folder = Self::folder();
        let _ = adopt(&folder.with_file_name("acre-voice"), &folder);
        folder
    }

    /// A damaged file is set aside rather than silently overwritten.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let Ok(text) = std::fs::read_to_string(path) else { return (Self::default(), None) };
        match toml::from_str(&text) {
            Ok(c) => (c, None),
            Err(e) => {
                let aside = path.with_extension("broken.toml");
                let _ = std::fs::rename(path, &aside);
                (
                    Self::default(),
                    Some(format!(
                        "Settings could not be read and were reset; the old file is {}. {e}",
                        aside.display()
                    )),
                )
            }
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap_or(path))?;
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, toml::to_string_pretty(self)?)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }

    pub fn acre(&self) -> Settings {
        Settings {
            global_volume: self.acre_global_volume,
            premix_volume: self.acre_premix_volume,
            disable_unmute: self.acre_disable_unmute,
            disable_radio_noise: self.acre_disable_radio_noise,
        }
    }

    pub fn set_acre(&mut self, s: &Settings) {
        self.acre_global_volume = s.global_volume;
        self.acre_premix_volume = s.premix_volume;
        self.acre_disable_unmute = s.disable_unmute;
        self.acre_disable_radio_noise = s.disable_radio_noise;
    }
}

fn adopt(old: &Path, new: &Path) -> std::io::Result<()> {
    if new.exists() || !old.join("config.toml").exists() {
        return Ok(());
    }
    // In one step at the end, so that a failure cannot leave half a folder.
    let temporary = new.with_extension("tmp");
    copy_folder(old, &temporary)?;
    std::fs::rename(temporary, new)
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flag_choice_can_be_saved() {
        for country in [Shown::Windows, Shown::Nothing, Shown::Chosen("SE".into())] {
            let people = BTreeMap::from([("Bob".to_owned(), 0.5)]);
            #[cfg(windows)]
            let window = Some(Place { x: -5, y: 7, width: 420.0, height: 640.5, maximized: true });
            let c = Config {
                country,
                people,
                #[cfg(windows)]
                window,
                ..Config::default()
            };
            assert_eq!(toml::from_str::<Config>(&toml::to_string_pretty(&c).unwrap()).unwrap(), c);
        }
    }

    #[test]
    fn settings_survive_the_new_name() {
        let base = std::env::temp_dir().join(format!("crate-adopt-{}", std::process::id()));
        let (old, new) = (base.join("acre-voice"), base.join("crate-voice"));
        adopt(&old, &new).unwrap();
        assert!(!new.exists());
        std::fs::create_dir_all(old.join("sounds")).unwrap();
        std::fs::write(old.join("config.toml"), "name = \"first\"").unwrap();
        std::fs::write(old.join("sounds/click.wav"), "x").unwrap();
        adopt(&old, &new).unwrap();
        assert_eq!(Config::load(&new.join("config.toml")).0.name, "first");
        assert!(new.join("sounds/click.wav").exists() && old.join("config.toml").exists());
        // Only once: later changes to either are not mixed.
        std::fs::write(old.join("config.toml"), "name = \"second\"").unwrap();
        adopt(&old, &new).unwrap();
        assert_eq!(Config::load(&new.join("config.toml")).0.name, "first");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn settings_are_kept_and_damage_is_noticed() {
        let folder = std::env::temp_dir().join(format!("crate-config-{}", std::process::id()));
        let path = folder.join("new/config.toml");
        assert_eq!(Config::load(&path), (Config::default(), None));
        let mut config = Config { name: "Ann".into(), ..Config::default() };
        let game = Settings { global_volume: 0.5, premix_volume: 0.7, disable_unmute: true, disable_radio_noise: true };
        config.set_acre(&game);
        assert_eq!(config.acre(), game);
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path), (config.clone(), None));

        std::fs::write(&path, "name = 5").unwrap();
        let (fresh, trouble) = Config::load(&path);
        assert_eq!(fresh, Config::default());
        assert!(trouble.unwrap().contains("config.broken.toml"));
        assert_eq!(std::fs::read_to_string(path.with_extension("broken.toml")).unwrap(), "name = 5");
        // A file where the folder should be.
        assert!(config.save(&path.with_extension("broken.toml").join("config.toml")).is_err());
        assert!(Config::folder().ends_with("crate-voice"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
