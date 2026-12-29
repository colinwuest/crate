//! The window with an invented evening in it, for looking at it and for the pictures in `docs`,
//! which `tools/pictures.ps1` takes.
//!
//!     cargo run -p acre-client --example scene -- main light
//!     cargo run -p acre-client --example scene -- settings dark picture.png
//!
//! What to show: main, wide (with the chat), settings, strict (settings where
//! only push to talk is allowed), admin (settings of an administrator), ban, login, connecting, trouble or setup. With a file name, it
//! saves a picture there and ends, after running a script in the page if there is one, too. It uses neither Arma's connection nor any sound device.

use acre_client::codec::{Encoder, PACKET};
use acre_client::config::Config;
use acre_client::country::Shown;
use acre_client::gui::{self, Stage};
use acre_client::net::Network;
use acre_client::state::{Link, State};
use acre_client::update::{Progress, Status as Update};
use acre_client::{setup, window};
use acre_dummy::{endpoint, Dummy};
use acre_proto::{Country, Quality, Status, ToServer, Voice};
use acre_server::{ChannelConfig, Identity, Server};
use serde_json::json;
use std::time::Duration;

#[path = "../tests/page/mod.rs"]
mod page;

/// Name, country, loss of what they hear in hundredths of a percent, in the game, talking.
const PEOPLE: [(&str, &str, u16, bool, bool); 9] = [
    ("Alvarez", "ES", 0, true, false),
    ("Bennett", "US", 0, true, true),
    ("Dubois", "FR", 180, true, false),
    ("Eriksson", "SE", 0, true, false),
    ("Okafor", "NG", 240, true, true),
    ("Silva", "BR", 900, true, false),
    ("Tanaka", "JP", 0, true, false),
    ("Kowalski", "PL", 0, false, false),
    ("Novak", "CZ", 0, false, false),
];

/// After how many milliseconds, by whom, and what.
const WRITTEN: [(u64, &str, &str); 8] = [
    (60, "Eriksson", "Slots are open, briefing at 18:50. Still looking for a medic."),
    (20, "Okafor", "I know a great joke about radios, but nobody ever receives it. Over."),
    (20, "Dubois", "😂😂"),
    (20, "Bennett", "Out. Please."),
    (20, "Tanaka", "Too much static in that one 📻"),
    (20, "Eriksson", "Okafor is the medic now. That joke needs one."),
    (20, "Okafor", "Worth it 🫡"),
    (20, "Alvarez", "Mods: https://example.org/modlist.html. No jokes in there, I checked."),
];

/// By whom, to the message that starts like this, and with what.
const REACTIONS: [(&str, &str, char); 10] = [
    ("Silva", "I know a great", '😂'),
    ("Alvarez", "I know a great", '😂'),
    ("Harris", "I know a great", '😂'),
    ("Eriksson", "I know a great", '🙄'),
    ("Bennett", "I know a great", '📻'),
    ("Alvarez", "Okafor is", '🤣'),
    ("Dubois", "Okafor is", '🤣'),
    ("Tanaka", "Okafor is", '🤣'),
    ("Bennett", "Okafor is", '🚑'),
    ("Silva", "Worth it", '🧡'),
];

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let screen = arguments.first().map_or("main", String::as_str).to_owned();
    let dark = arguments.get(1).is_some_and(|t| t == "dark");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = |name: &str, password: &str| ChannelConfig {
        name: name.into(),
        password: password.into(),
        ..Default::default()
    };
    let config = acre_server::Config {
        listen: ([127, 0, 0, 1], 0).into(),
        name: "Example Group".into(),
        password: String::new(),
        admin_password: "boss".into(),
        voice_activation: screen != "strict",
        channels: vec![
            ChannelConfig { symbol: "🏠".into(), ..channel("Lobby", "") },
            ChannelConfig { symbol: "📻".into(), ..channel("ACRE", "") },
            ChannelConfig { symbol: "🎓".into(), ..channel("Training", "") },
            ChannelConfig { symbol: "🚁".into(), inside: "Training".into(), ..channel("Pilots", "") },
            ChannelConfig { symbol: "✚".into(), inside: "Training".into(), ..channel("Medics", "") },
            ChannelConfig { symbol: "⭐".into(), ..channel("Staff", "secret") },
        ],
        ..Default::default()
    };
    let guard = runtime.enter();
    let server = Server::bind(config, &Identity::generate().unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    runtime.spawn(server.serve(std::future::pending()));

    let state = State::new(
        Config {
            name: "Harris".into(),
            server: if screen == "login" { "voice.example.org".into() } else { address.to_string() },
            country: Shown::Chosen("CA".into()),
            talk_key: Some(86),
            ..Config::default()
        },
        None,
    )
    .shared();
    let mut network = Network::new(state.clone()).unwrap();
    let update = Update::default();
    // Nobody reads what the game is told, but it has to go somewhere.
    let (game, messages) = std::sync::mpsc::sync_channel(1000);
    std::thread::spawn(move || messages.into_iter().for_each(drop));

    if matches!(screen.as_str(), "main" | "wide" | "settings" | "strict" | "admin" | "ban" | "trouble") {
        for (name, country, loss, in_game, talking) in PEOPLE {
            runtime.spawn(async move {
                let mut dummy = Dummy::join(&endpoint().unwrap(), address, name, "").await.unwrap();
                dummy.say(&ToServer::Country(Country::new(country))).await.unwrap();
                let quality = Quality {
                    ping_ms: 9 + name.bytes().map(u16::from).sum::<u16>() % 90,
                    loss_out: 0,
                    loss_in: Some(loss),
                };
                dummy.say(&ToServer::Quality(quality)).await.unwrap();
                let status = Status { in_game, microphone_muted: name == "Tanaka", ..Status::default() };
                dummy.say(&ToServer::Status(status)).await.unwrap();
                if name == "Eriksson" {
                    dummy.say(&ToServer::Admin("boss".into())).await.unwrap();
                }
                let channel = if in_game { 1 } else { 3 * u16::from(name == "Novak") };
                dummy.say(&ToServer::Join { channel, password: String::new() }).await.unwrap();
                dummy.say(&ToServer::ReadsChat).await.unwrap();
                for (pause, who, text) in WRITTEN {
                    tokio::time::sleep(Duration::from_millis(pause)).await;
                    if who == name {
                        dummy.say(&ToServer::Say { to: None, text: text.into() }).await.unwrap();
                    }
                }
                for (_, start, emoji) in REACTIONS.iter().filter(|r| r.0 == name) {
                    let number = |m: &acre_proto::ToClient| match m {
                        acre_proto::ToClient::Said(s) if s.text.starts_with(start) => Some(s.number),
                        _ => None,
                    };
                    let number = dummy.wait(number).await.unwrap();
                    dummy.say(&ToServer::React { to: None, number, emoji: *emoji, on: true }).await.unwrap();
                }
                let mut encoder = Encoder::new().unwrap();
                for sequence in (0..=u16::MAX).cycle() {
                    if talking {
                        let voice = Voice { sequence, last: false, opus: encoder.encode(&[500; PACKET]).into() };
                        let _ = dummy.connection.send_datagram(voice.to_server());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
        }
        std::thread::sleep(Duration::from_millis(300));
        network.connect();
        let mut s = state.lock();
        s.on_game_connected(game);
        s.on_game_message("getPluginVersion:,");
        s.on_game_message("getVOIPServerName:");
    }
    if matches!(screen.as_str(), "admin" | "ban") {
        let mut guests = Vec::new();
        for name in ["Loudmouth", "Gatecrasher with a remarkably long name"] {
            guests.push(runtime.block_on(Dummy::join(&endpoint().unwrap(), address, name, "")).unwrap());
        }
        std::thread::sleep(Duration::from_millis(500));
        state.lock().become_admin("boss".into());
        std::thread::sleep(Duration::from_millis(300));
        state.lock().dismiss(guests[0].id, true, "Played music on the command net for half an hour".into());
        state.lock().dismiss(guests[1].id, true, String::new());
    }
    if screen == "trouble" {
        *update.lock() = Progress::Ready(acre_update::Version::parse("9.8.7").unwrap());
        let mut s = state.lock();
        s.problems.insert("microphone", "Windows does not allow access to it".into());
        s.set_muted(true, false);
        s.warn("This voice server has no channel for the mission (none with \"ACRE\" in its name).");
    }
    if screen == "connecting" {
        state.lock().link = Link::Connecting;
    }
    drop(guard);
    let ears = state.clone();
    std::thread::spawn(move || loop {
        let mut s = ears.lock();
        s.render(&mut [0; 960], 2);
        // Our own reaction, as soon as there is something to react to.
        for (_, start, emoji) in REACTIONS.iter().filter(|r| r.0 == "Harris") {
            let line = s.chat.channel.lines.iter().find(|l| l.text.starts_with(start));
            let number = line
                .filter(|l| l.reactions.len() > 2 && !l.reactions.iter().any(|r| r.names.contains(&"Harris".into())));
            if let Some(number) = number.map(|l| l.number) {
                s.react(None, number, *emoji, true);
            }
        }
        drop(s);
        std::thread::sleep(Duration::from_millis(10));
    });

    let (mut stage, mut options): (Box<dyn Stage>, _) = if screen == "setup" {
        let (done, results) = std::sync::mpsc::channel();
        std::mem::forget(done);
        (Box::new(setup::Window::new(results)), setup::options())
    } else {
        (Box::new(window::App::new("nothing.exe".into(), state, network, update)), window::options(None))
    };
    if matches!(screen.as_str(), "settings" | "strict" | "admin") {
        stage.act(json!({ "open_settings": true })).unwrap();
    }
    if screen == "wide" {
        options.size = (960.0, 640.0);
    }
    options.theme = Some(if dark { tauri::Theme::Dark } else { tauri::Theme::Light });
    options.folder = std::env::temp_dir().join(format!("crate-scene-{}", if dark { "dark" } else { "light" }));
    // As somebody would do it.
    let ban = "const all = [...document.querySelectorAll('.person')];
        all.find((p) => p.textContent.includes('Silva')).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true }));
        [...document.querySelectorAll('.menu button')].at(-1).click();";
    let Some(file) = arguments.get(2) else {
        let later = move |w: &tauri::WebviewWindow| {
            let w = w.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if screen == "ban" {
                    w.eval(ban).unwrap();
                }
            });
        };
        return gui::show(stage, options, later).unwrap();
    };
    let size = options.size;
    let page = page::Page::open(stage, options, (size.0 as u32, size.1 as u32));
    std::thread::sleep(Duration::from_secs(3));
    let first = if screen == "ban" { ban } else { arguments.get(3).map_or("0", String::as_str) };
    page.ask(first);
    std::thread::sleep(Duration::from_millis(900));
    std::fs::write(file, page.picture()).unwrap();
}
