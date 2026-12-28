//! The window with an invented evening in it, for looking at it and for the pictures in `docs`,
//! which `tools/pictures.ps1` takes.
//!
//!     cargo run -p acre-client --example scene -- main light
//!     cargo run -p acre-client --example scene -- settings dark picture.png
//!
//! What to show: main, settings, strict (settings where
//! only push to talk is allowed), admin (settings of an administrator), ban, login, connecting, trouble or setup. With a file name, it
//! saves a picture there and ends. It uses neither Arma's connection nor any sound device.

use acre_client::codec::{Encoder, PACKET};
use acre_client::config::Config;
use acre_client::country::Shown;
use acre_client::net::Network;
use acre_client::state::{Link, State};
use acre_client::update::{Progress, Status as Update};
use acre_client::{setup, window::App};
use acre_dummy::{endpoint, Dummy};
use acre_proto::{Country, Quality, Status, ToServer, Voice};
use acre_server::{ChannelConfig, Identity, Server};
use eframe::egui;
use std::time::{Duration, Instant};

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

struct Scene {
    show: Box<dyn FnMut(&mut egui::Ui)>,
    picture: Option<String>,
    begin: Instant,
}

impl eframe::App for Scene {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        (self.show)(ui);
        if self.begin.elapsed() > Duration::from_secs(4) {
            if let Some(file) = self.picture.take() {
                let ctx = ui.ctx().clone();
                let save = move |image: std::sync::Arc<egui::ColorImage>| {
                    let to = std::fs::File::create(&file).unwrap();
                    let mut encoder = png::Encoder::new(to, image.resolution()[0] as u32, image.resolution()[1] as u32);
                    encoder.set_color(png::ColorType::Rgba);
                    encoder.write_header().unwrap().write_image_data(image.as_raw()).unwrap();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                };
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(save)));
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
}

fn main() -> eframe::Result {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let screen = arguments.first().map_or("main", String::as_str).to_owned();
    let theme = if arguments.get(1).is_some_and(|t| t == "dark") { egui::Theme::Dark } else { egui::Theme::Light };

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

    if matches!(screen.as_str(), "main" | "settings" | "strict" | "admin" | "ban" | "trouble") {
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
                if in_game {
                    dummy.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
                }
                let mut encoder = Encoder::new().unwrap();
                for sequence in (0..=u16::MAX).cycle() {
                    if talking {
                        let voice = Voice { sequence, last: false, opus: encoder.encode(&[500; PACKET]).into() };
                        let _ = dummy.connection.send_datagram(voice.to_server());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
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
        ears.lock().render(&mut [0; 960], 2);
        std::thread::sleep(Duration::from_millis(10));
    });

    let size = match screen.as_str() {
        "setup" => [280.0, 300.0],
        "admin" => [420.0, 1130.0],
        "settings" | "strict" => [420.0, 1010.0], // all of them
        _ => [420.0, 620.0],
    };
    let mut show: Box<dyn FnMut(&mut egui::Ui)> = if screen == "setup" {
        let (done, results) = std::sync::mpsc::channel();
        std::mem::forget(done);
        let mut window = setup::Window::new(results);
        Box::new(move |ui| window.show(ui))
    } else {
        let mut app = App::new("nothing.exe".into(), state, network, update);
        if screen == "ban" {
            app.ask_to_dismiss(1, "Silva".into(), true);
        }
        if matches!(screen.as_str(), "settings" | "strict" | "admin") {
            app.toggle_settings();
        }
        Box::new(move |ui| app.show(ui))
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_icon(setup::icon()),
        ..Default::default()
    };
    let scene = Scene {
        show: Box::new(move |ui| {
            let _alive = &runtime;
            show(ui)
        }),
        picture: arguments.get(2).cloned(),
        begin: Instant::now(),
    };
    eframe::run_native(
        "CRATE",
        options,
        Box::new(move |c| {
            c.egui_ctx.set_theme(theme);
            Ok(Box::new(scene))
        }),
    )
}
