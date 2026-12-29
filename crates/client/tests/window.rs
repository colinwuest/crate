//! The window, operated by a robot: it finds things by their text, as people do.
#![cfg(windows)]

use acre_client::codec::{Encoder, PACKET};
use acre_client::config::{Activation, Config};
use acre_client::country::Shown;
use acre_client::net::{Network, IDENTITY_CHANGED};
use acre_client::state::{Link, Shared, State};
use acre_client::update::{Progress, Status as Update};
use acre_client::window::App;
use acre_client::{install, setup};
use acre_dummy::{endpoint, Dummy};
use acre_proto::{Country, Order, Quality, Status, ToClient, ToServer, Voice};
use acre_server::{ChannelConfig, Identity, Server};
use acre_update::Version;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

struct Robot {
    window: Harness<'static, App>,
    state: Shared,
    update: Update,
}

impl Robot {
    fn new(config: Config) -> Self {
        Self::with_program(config, PathBuf::from("nothing.exe"))
    }

    fn with_program(config: Config, program: PathBuf) -> Self {
        let state = State::new(config, None).shared();
        let network = Network::new(state.clone()).unwrap();
        let update = Update::default();
        let mut app = App::new(program, state.clone(), network, update.clone());
        app.pressed = || None;
        let window = Harness::builder()
            .with_size([420.0, 1160.0])
            .with_step_dt(0.02)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app);
        let mut robot = Self { window, state, update };
        robot.look();
        robot
    }

    fn look(&mut self) {
        self.window.run_steps(3);
    }

    fn sees(&self, text: &str) -> bool {
        self.window.query_all_by_label_contains(text).next().is_some()
    }

    fn wait_for(&mut self, text: &str) {
        let start = Instant::now();
        while !self.sees(text) {
            assert!(start.elapsed() < Duration::from_secs(8), "waiting for {text:?}, seeing {:#?}", self.window.root());
            std::thread::sleep(Duration::from_millis(10));
            self.window.step();
        }
    }

    fn click(&mut self, text: &str) {
        self.window.get_by_label(text).click();
        self.look();
    }

    /// For what may move at the very moment it is clicked.
    fn click_until(&mut self, text: &str, expected: &str) {
        let start = Instant::now();
        while !self.sees(expected) {
            assert!(start.elapsed() < Duration::from_secs(8), "clicking {text:?} for {expected:?}");
            if let Some(button) = self.window.query_by_label(text) {
                button.click();
            }
            self.look();
        }
    }

    fn wait_until_gone(&mut self, name: &str) {
        let start = Instant::now();
        while self.window.query_by_label(name).is_some() {
            assert!(start.elapsed() < Duration::from_secs(8), "{name:?} is still there");
            std::thread::sleep(Duration::from_millis(10));
            self.window.step();
        }
    }

    fn double_click(&mut self, text: &str) {
        // Or the last click before would make it three.
        self.window.run_steps(20);
        let at = self.window.get_by_label(text).rect().center();
        for pressed in [true, false, true, false] {
            self.window.event(egui::Event::PointerMoved(at));
            let button = egui::PointerButton::Primary;
            self.window.event(egui::Event::PointerButton { pos: at, button, pressed, modifiers: Default::default() });
            self.window.step();
        }
        self.look();
    }

    /// Opens a list by what it shows now, and picks something from it.
    fn choose(&mut self, now: &str, what: &str) {
        let list = self.window.get_all_by_role(egui::accesskit::Role::ComboBox);
        list.into_iter().find(|n| n.accesskit_node().value().as_deref() == Some(now)).expect(now).click();
        self.look();
        self.click(what);
    }

    fn hover(&mut self, at: egui::Pos2) {
        // Off it first, or it would count as the same hover.
        self.window.hover_at(egui::pos2(1.0, 1.0));
        self.window.step();
        self.window.hover_at(at);
        self.window.run_steps(60);
    }

    fn type_into(&mut self, field: &str, text: &str) {
        self.window.get_by_label(field).focus();
        self.window.step();
        self.window.get_by_label(field).type_text(text);
        self.look();
    }

    fn config(&self) -> Config {
        self.state.lock().config.clone()
    }
}

/// Runs until what comes with the address is dropped.
fn serve(runtime: &Runtime) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    serve_with(runtime, &[("Lobby", ""), ("ACRE", ""), ("Staff", "secret")])
}

fn serve_with(runtime: &Runtime, channels: &[(&str, &str)]) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let config = acre_server::Config { channels: named(channels), ..rules() };
    run(runtime, config)
}

fn named(channels: &[(&str, &str)]) -> Vec<ChannelConfig> {
    let channel =
        |(n, p): &(&str, &str)| ChannelConfig { name: (*n).into(), password: (*p).into(), ..Default::default() };
    channels.iter().map(channel).collect()
}

fn rules() -> acre_server::Config {
    acre_server::Config {
        listen: ([127, 0, 0, 1], 0).into(),
        name: "Our server".into(),
        password: "sesame".into(),
        ..Default::default()
    }
}

fn run(runtime: &Runtime, config: acre_server::Config) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let _guard = runtime.enter();
    let server = Server::bind(config, &Identity::generate().unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    runtime.spawn(server.serve(async { drop(stopped.await) }));
    (address, stop)
}

fn join(runtime: &Runtime, server: SocketAddr, name: &str) -> Dummy {
    let _guard = runtime.enter();
    runtime.block_on(Dummy::join(&endpoint().unwrap(), server, name, "sesame")).unwrap()
}

#[test]
fn an_evening() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let mut others: Vec<_> = ["Bob", "Cat", "Dan"].map(|n| join(&runtime, server, n)).into();
    let mut say = |who: usize, what: ToServer| runtime.block_on(others[who].say(&what)).unwrap();
    for (who, (country, loss)) in [("NO", 0), ("SE", 300), ("DE", 2000)].into_iter().enumerate() {
        say(who, ToServer::Country(Country::new(country)));
        say(who, ToServer::Quality(Quality { ping_ms: 25, loss_out: 0, loss_in: Some(loss) }));
    }
    say(1, ToServer::Status(Status { microphone_muted: true, in_game: true, ..Status::default() }));
    say(2, ToServer::Status(Status { sound_muted: true, ..Status::default() }));

    let mut ann = Robot::new(Config { password: "sesame".into(), ..Config::default() });
    assert!(ann.sees("No push-to-talk key yet") && ann.sees("Waiting for Arma 3") && ann.sees("Not talking"));
    ann.click("Connect"); // not possible without a name
    assert!(ann.sees("Your name"));
    ann.type_into("Your name", "Ann");
    ann.type_into("Server", &server.to_string());
    ann.click("Connect when started");
    ann.window.get_by_label("Server").focus();
    ann.look();
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    ann.wait_for("Disconnect");
    for text in ["Lobby", "ACRE", "Staff (password)", "Ann", "Bob", "Cat", "in game", "mic off", "sound off"] {
        ann.wait_for(text);
    }
    assert!(!ann.sees("First connection to") && ann.sees("Connected 0:0") && ann.sees("Loss out 0.0%"));
    assert!(ann.config().connect_on_start && ann.config().known_servers.len() == 1);

    assert_eq!(ann.window.query_all_by_label("25 ms").count(), 3);
    // Flags are to the left of the names, signals at the right edge.
    ann.window.run_steps(20);
    for (name, country, grade) in [
        ("Bob", "Norway", "Good connection"),
        ("Cat", "Sweden", "Some packet loss"),
        ("Dan", "Germany", "Bad connection"),
    ] {
        let place = ann.window.get_by_label(name).rect();
        ann.hover(place.left_center() - egui::vec2(12.0, 0.0));
        assert!(ann.sees(country), "{country}");
        ann.hover(egui::pos2(379.0, place.center().y));
        assert!(ann.sees(grade) && ann.sees("Ping 25 ms"), "{grade}");
    }
    let statistics = ann.window.get_by_label_contains("Connected 0:").rect().center();
    ann.hover(statistics);
    assert!(ann.sees("The connection has not dropped."));

    // Bob is too quiet.
    ann.window.get_by_label("Bob").click_secondary();
    ann.look();
    assert!(ann.sees("Volume of Bob"));
    let slider = ann.window.get_by_role(egui::accesskit::Role::Slider).rect();
    ann.window.drag_at(slider.center());
    ann.window.step();
    ann.window.drop_at(slider.left_center());
    ann.look();
    assert!(ann.config().people["Bob"] < 0.2, "{:?}", ann.config().people);
    if !ann.sees("Reset") {
        ann.window.get_by_label("Bob").click_secondary();
        ann.look();
    }
    ann.click("Reset");
    assert!(ann.config().people.is_empty());
    ann.state.lock().config.people.insert("Bob".into(), 0.0);
    ann.look();
    assert!(ann.sees("silenced by you"));

    // Bob says something.
    let mut encoder = Encoder::new().unwrap();
    for sequence in 0..8 {
        let voice = Voice { sequence, last: false, opus: encoder.encode(&[500; PACKET]).into() };
        others[0].connection.send_datagram(voice.to_server()).unwrap();
    }
    let id = others[0].id;
    let start = Instant::now();
    while !ann.state.lock().is_talking(id) {
        assert!(start.elapsed() < Duration::from_secs(3));
        ann.state.lock().render(&mut [0; 960], 2);
        std::thread::sleep(Duration::from_millis(5));
    }
    ann.look();

    // Other channels: one open, one with a password.
    let me = |ann: &Robot| ann.state.lock().online().unwrap().my_channel();
    let arrive = |ann: &mut Robot, channel: u16| {
        let start = Instant::now();
        while me(ann) != channel {
            assert!(start.elapsed() < Duration::from_secs(3), "still in {}", me(ann));
            std::thread::sleep(Duration::from_millis(5));
        }
        ann.look();
    };
    ann.double_click("ACRE");
    arrive(&mut ann, 1);
    ann.double_click("Staff (password)");
    assert!(ann.sees("Password for Staff"));
    ann.click("Cancel");
    assert!(!ann.sees("Password for Staff"));
    ann.double_click("Staff (password)");
    ann.window.event(egui::Event::Text("wrong".into()));
    ann.look();
    ann.click("Join");
    ann.wait_for("Wrong password for channel");
    ann.click("OK");
    assert!(!ann.sees("Wrong password for channel"));
    ann.double_click("Staff (password)");
    ann.window.event(egui::Event::Text("secret".into()));
    ann.look();
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    arrive(&mut ann, 2);

    // The other way to change channels.
    let lobby = ann.window.get_by_label("Lobby").rect().center();
    ann.hover(lobby);
    ann.click("Join");
    arrive(&mut ann, 0);

    ann.click("Mute mic");
    ann.click("Mute sound");
    assert!(ann.sees("Mic is off") && ann.sees("Sound is off"));
    assert!(ann.state.lock().microphone_muted && ann.state.lock().sound_muted);
    ann.click("Disconnect");
    ann.wait_for("Your name");
}

#[test]
fn every_setting() {
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        microphone: Some("a headset long gone".into()),
        country: Shown::Nothing,
        ..Config::default()
    });
    ann.click("Settings");
    assert!(ann.sees(&format!("CRATE {}", acre_update::CURRENT)));
    ann.choose("Unplugged (using default)", "Windows default");
    assert_eq!(ann.config().microphone, None);

    for (label, value) in [
        ("Automatic volume", (|c| c.automatic_gain) as fn(&Config) -> bool),
        ("Remove background noise", |c| c.noise_suppression),
        ("Move to the ACRE channel when Arma connects", |c| c.follow_game),
        ("Install updates automatically", |c| c.automatic_updates),
    ] {
        assert!(value(&ann.config()), "{label}");
        ann.click(label);
        assert!(!value(&ann.config()), "{label}");
    }
    assert!(!ann.config().echo_cancellation);
    ann.click("Remove echo");
    assert!(ann.config().echo_cancellation);
    // Speakers, microphone.
    let sliders: Vec<_> =
        ann.window.get_all_by_role(egui::accesskit::Role::Slider).map(|s| s.rect().left_center()).collect();
    assert_eq!(sliders.len(), 2);
    for at in sliders {
        ann.window.drag_at(at + egui::vec2(1.0, 0.0));
        ann.window.step();
        ann.window.drop_at(at + egui::vec2(1.0, 0.0));
        ann.look();
    }
    assert!(ann.config().volume < 0.2 && ann.config().microphone_gain < 0.2, "{:?}", ann.config());

    ann.click("Voice activation");
    assert_eq!(ann.config().activation, Activation::Voice);
    assert!(!ann.sees("Hears speech"));
    ann.state.lock().input_speech = 1.0;
    ann.state.lock().input_level = 0.5;
    ann.look();
    assert!(ann.sees("Hears speech"));
    ann.click("Push to talk");

    // Keys, in the order talk, microphone, sound.
    fn first<'a>(ann: &'a Robot, text: &'a str) -> egui_kittest::Node<'a> {
        ann.window.get_all_by_label(text).next().unwrap()
    }
    first(&ann, "Choose…").click();
    ann.look();
    assert!(ann.sees("Press a key"));
    ann.window.state_mut().pressed = || Some(0x1b);
    ann.look();
    ann.window.state_mut().pressed = || None;
    assert_eq!(ann.config().talk_key, None, "Esc cancels");
    for _ in 0..3 {
        first(&ann, "Choose…").click();
        ann.window.step();
        ann.window.state_mut().pressed = || Some(86);
        ann.look();
        ann.window.state_mut().pressed = || None;
        ann.look();
    }
    let c = ann.config();
    assert_eq!([c.talk_key, c.mute_microphone_key, c.mute_sound_key], [Some(86); 3]);
    first(&ann, "Clear").click();
    ann.look();
    assert_eq!(ann.config().talk_key, None);

    ann.choose("None", "Albania");
    assert_eq!(ann.config().country, Shown::Chosen("AL".into()));
    ann.choose("Albania", "None");
    assert_eq!(ann.config().country, Shown::Nothing);

    let version = Version::parse("9.8.7").unwrap();
    for (progress, text) in [
        (Progress::Latest, "the latest version"),
        (Progress::Downloading(version), "Downloading 9.8.7"),
        (Progress::Ready(version), "9.8.7 is ready"),
        (Progress::Failed("no network".into()), "No update: no network"),
    ] {
        *ann.update.lock() = progress;
        ann.look();
        assert!(ann.sees(text), "{text}");
    }
    ann.click("Close settings");
    assert!(!ann.sees("Remove background noise"));
}

#[test]
fn in_the_game() {
    let config = Config { name: "Ann".into(), talk_key: Some(86), ..Config::default() };
    let mut ann = Robot::new(config);
    let (game, _messages) = std::sync::mpsc::sync_channel(100);
    ann.state.lock().on_game_connected(game);
    ann.state.lock().on_game_message("getPluginVersion:,");
    ann.state.lock().on_game_message("getVOIPServerName:");
    ann.look();
    // The state in the middle and the version on the right, where the buttons end. In the
    // smallest window the state makes room.
    for width in [420.0, 340.0] {
        ann.window.set_size(egui::vec2(width, 1160.0));
        ann.look();
        let place = |text| ann.window.get_by_label_contains(text).rect();
        let (state, version, last) = (place("Arma 3 connected"), place("ACRE2 2."), place("Settings"));
        assert!((version.right() - last.right()).abs() < 1.5, "{version} {last}");
        assert!(state.right() < version.left(), "{state} {version}");
        // Its icon is on the left of it.
        let middle = (state.left() - 26.0 + state.right()) / 2.0;
        assert_eq!((middle - width / 2.0).abs() < 1.5, width > 400.0, "{state}");
    }
    ann.window.set_size(egui::vec2(420.0, 1160.0));
    ann.look();
    ann.state.lock().transmitting = true;
    for (start, text) in [
        ("startRadioSpeaking:R,", "Talking on the radio"),
        ("startIntercomSpeaking:,", "Talking on the intercom"),
        ("startZeusSpeaking:,", "Talking as Zeus"),
    ] {
        ann.state.lock().engine.on_voice_connected(1);
        ann.state.lock().on_game_message(start);
        ann.look();
        assert!(ann.sees(text), "{text}");
        ann.state.lock().on_game_message(&start.replace("start", "stop"));
    }
    ann.look();
    assert!(ann.sees("Talking") && !ann.sees("Not talking"));

    // An update must not interrupt.
    *ann.update.lock() = Progress::Ready(Version::parse("9.8.7").unwrap());
    ann.look();
    ann.click("Restart now");
    assert_eq!(*ann.update.lock(), Progress::Ready(Version::parse("9.8.7").unwrap()));
}

#[test]
fn trouble_with_the_connection() {
    let runtime = Runtime::new().unwrap();
    let (server, stop) = serve(&runtime);
    // Someone else is there now.
    let known = std::collections::BTreeMap::from([(server.to_string(), "0".repeat(64))]);
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        known_servers: known,
        ..Config::default()
    });
    ann.click("Connect");
    ann.wait_for(IDENTITY_CHANGED);
    ann.click("Trust the new identity");
    ann.wait_for("Disconnect");

    // The server goes away.
    drop(stop);
    ann.wait_for("Connection lost. Reconnecting in");
    ann.click("Now");
    ann.wait_for("onnecting to 127.0.0.1");
    ann.click_until("Cancel", "Your name");

    // On the way back.
    ann.state.lock().drops = 1;
    ann.state.lock().link = Link::Connecting;
    ann.look();
    assert!(ann.sees("Reconnecting to 127.0.0.1"));

    // Never been there.
    ann.state.lock().drops = 0;
    ann.state.lock().link = Link::Connecting;
    ann.look();
    assert!(ann.sees("Connecting to 127.0.0.1"));
    ann.state.lock().retry_at = Some(Instant::now() + Duration::from_secs(5));
    ann.look();
    assert!(ann.sees("No connection yet. Trying again in 5 s"));
    ann.click("Cancel");
    ann.wait_for("Your name");
}

#[test]
fn updates_are_installed_on_request() {
    let folder = std::env::temp_dir().join(format!("crate-restart-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    // Any program will do; this one ends at once.
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
    let program = folder.join(install::PROGRAM);
    std::fs::write(&program, "old").unwrap();
    let new = folder.join("crate-update-999.0.0.exe");
    std::fs::copy(&system, &new).unwrap();

    let mut ann = Robot::with_program(Config { name: "Ann".into(), ..Config::default() }, program.clone());
    *ann.update.lock() = Progress::Ready(Version::parse("999.0.0").unwrap());
    ann.look();
    assert!(ann.sees("CRATE 999.0.0 is ready"));
    ann.window.get_by_label("Restart now").click();
    ann.window.step();
    ann.window.step();
    assert!(!new.exists() && std::fs::read(&program).unwrap() == std::fs::read(&system).unwrap());
    // One that is no program at all.
    std::fs::write(&new, "nonsense").unwrap();
    ann.window.get_by_label("Restart now").click();
    ann.look();
    assert!(matches!(&*ann.update.lock(), Progress::Failed(_)), "{:?}", ann.update.lock());
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_hundred_and_twenty_people_are_drawn_quickly() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let from = {
        let _guard = runtime.enter();
        endpoint().unwrap()
    };
    let others: Vec<Dummy> = (0..119)
        .map(|n| {
            let name = format!("Player {n}");
            let mut d = runtime.block_on(Dummy::join(&from, server, &name, "sesame")).unwrap();
            runtime.block_on(d.say(&ToServer::Country(Country::new("SE")))).unwrap();
            d
        })
        .collect();
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.wait_for("Player 118");
    let start = Instant::now();
    ann.window.run_steps(50);
    let frame = start.elapsed() / 50;
    println!("one picture: {frame:?}");
    // It draws ten a second.
    assert!(frame < Duration::from_millis(30), "{frame:?}");
    drop(others);
}

#[test]
fn the_installer_tells_what_went_wrong() {
    let install = |result: Option<anyhow::Result<PathBuf>>| {
        let (done, results) = std::sync::mpsc::channel();
        if let Some(result) = result {
            done.send(result).unwrap();
        }
        drop(done);
        let mut window = Harness::builder()
            .with_size([280.0, 300.0])
            .build_ui_state(|ui, w: &mut setup::Window| w.show(ui), setup::Window::new(results));
        window.run_steps(2);
        assert!(window.query_by_label("Installing…").is_some());
        std::thread::sleep(Duration::from_millis(1250));
        window.run_steps(2);
        window
    };
    let window = install(Some(Err(anyhow::anyhow!("the disk is full"))));
    assert!(window.query_by_label("Could not install: the disk is full").is_some());
    window.get_by_label("Close").click();
    let window = install(Some(Ok(PathBuf::from("missing.exe"))));
    assert!(window.query_by_label_contains("missing.exe is missing").is_some());
    // Both are clicked with the window still there.
    let mut window = install(Some(Err(anyhow::anyhow!("no"))));
    window.get_by_label("Close").click();
    window.run_steps(2);
    let (_working, results) = std::sync::mpsc::channel();
    let mut window =
        Harness::builder().build_ui_state(|ui, w: &mut setup::Window| w.show(ui), setup::Window::new(results));
    std::thread::sleep(Duration::from_millis(1250));
    window.run_steps(2);
    assert!(window.query_by_label("Installing…").is_some(), "it takes as long as it takes");
    let window = install(None);
    assert!(window.query_by_label_contains("stopped unexpectedly").is_some());
}

/// The real program, with folders and pipes of its own.
#[test]
fn installs_starts_and_removes_itself() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let root = std::env::temp_dir().join(format!("crate-itself-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let setup = root.join("CRATE-Setup.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_crate-voice"), &setup).unwrap();
    let run = |program: &PathBuf, arguments: &[&str]| {
        let mut command = std::process::Command::new(program);
        command.args(arguments).env("CRATE_INSTALL_ROOT", &root).env("APPDATA", root.join("settings"));
        command.env("CRATE_PIPES", format!("crate_itself_{}", std::process::id())).spawn().unwrap()
    };
    // Something is where it belongs.
    std::fs::write(root.join("CRATE"), "").unwrap();
    assert!(!run(&setup, &["--quiet"]).wait().unwrap().success());
    std::fs::remove_file(root.join("CRATE")).unwrap();
    // As by a double-click: this shows a window, and starts what it has installed.
    // Computers without graphics, such as those that build releases, cannot show it.
    let mut first = run(&setup, &[]);
    let graphics = first.wait().unwrap().success();
    if !graphics {
        println!("without a window");
        assert!(run(&setup, &["--quiet"]).wait().unwrap().success());
    }
    let program = root.join("CRATE").join(install::PROGRAM);
    assert!(program.exists() && root.join("CRATE.lnk").exists());
    let settings = root.join("settings/crate-voice");
    std::fs::create_dir_all(&settings).unwrap();
    let config = format!("server = \"{server}\"\nname = \"Ann\"\npassword = \"sesame\"\n");
    std::fs::write(settings.join("config.toml"), config).unwrap();
    // The first start of a new version, which cannot bring along everything.
    let text = root.join("CRATE/LICENSE.txt");
    std::fs::remove_file(&text).unwrap();
    std::fs::create_dir(&text).unwrap();
    let registry = windows_registry::CURRENT_USER.create(r"Software\crate-try-out").unwrap();
    registry.set_string("DisplayVersion", "0.0.1").unwrap();
    // One that has ended, so that there is nothing to wait for.
    let mut second = run(&program, &["--after", &first.id().to_string(), "--connect"]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(second.try_wait().unwrap().is_none(), graphics, "it is running");
    std::fs::remove_dir(&text).unwrap();
    // It has to be recognised whatever the server is called.
    let title: Vec<u16> = "CRATE - Our server\0".encode_utf16().collect();
    let window = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(std::ptr::null(), title.as_ptr()) };
    assert_eq!(!window.is_null(), graphics, "the title");

    // Installing over it closes it first.
    assert!(run(&setup, &["--quiet"]).wait().unwrap().success());
    let start = Instant::now();
    while second.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "it did not close");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(second.wait().unwrap().success(), graphics);
    assert!(run(&program, &["--uninstall", "--quiet"]).wait().unwrap().success());
    assert!(!root.join("CRATE").exists() && !root.join("CRATE.lnk").exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// The real program again: downloads a new version, and becomes it at the next start.
#[test]
fn updates_itself() {
    let folder = std::env::temp_dir().join(format!("crate-becomes-{}", std::process::id()));
    let settings = folder.join("settings/crate-voice");
    std::fs::create_dir_all(&settings).unwrap();
    let program = folder.join(install::PROGRAM);
    std::fs::copy(env!("CARGO_BIN_EXE_crate-voice"), &program).unwrap();
    let mut new = std::fs::read(&program).unwrap();
    new.extend(b"VERSION=999.0.0");
    let offered = folder.join(acre_update::SETUP);
    std::fs::write(&offered, &new).unwrap();
    let release = toml::to_string(&acre_update::describe("999.0.0", &[&offered]).unwrap()).unwrap().into_bytes();
    std::fs::remove_file(offered).unwrap();
    let (sign, key) = acre_dummy::signer();
    std::fs::write(folder.join("key"), key).unwrap();
    let releases = acre_dummy::site(std::collections::BTreeMap::from([
        ("/latest/download/update.toml.sig".to_owned(), sign(&release)),
        ("/latest/download/update.toml".to_owned(), release),
        (format!("/download/v999.0.0/{}", acre_update::SETUP), new.clone()),
    ]));
    let run = || {
        let mut command = std::process::Command::new(&program);
        command.env("CRATE_INSTALL_ROOT", folder.join("elsewhere")).env("APPDATA", folder.join("settings"));
        command.env("CRATE_RELEASES", &releases).env("CRATE_RELEASES_KEY", folder.join("key"));
        command.env("CRATE_PIPES", format!("crate_becomes_{}", std::process::id())).spawn().unwrap()
    };
    let wait = |what: &str, there: &mut dyn FnMut() -> bool| {
        let start = Instant::now();
        while !there() {
            assert!(start.elapsed() < Duration::from_secs(20), "waiting for {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // Settings that cannot be read are no reason not to start.
    std::fs::write(settings.join("config.toml"), "name = 5").unwrap();
    let mut first = run();
    let downloaded = folder.join("crate-update-999.0.0.exe");
    let mut graphics = true;
    wait("the download", &mut || {
        // Computers without graphics cannot show its window, and then it ends.
        graphics = first.try_wait().unwrap().is_none();
        downloaded.exists() || !graphics
    });
    if !graphics {
        println!("without a window");
        std::fs::write(&downloaded, &new).unwrap();
    }
    let end = |child: &mut std::process::Child| {
        wait("the end", &mut || {
            install::close_running(&program);
            child.try_wait().unwrap().is_some()
        });
        assert_eq!(child.wait().unwrap().success(), graphics);
    };
    end(&mut first);

    // Something else holds on to it: this time it stays as it is.
    let hold = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::File::options().read(true), 1)
        .open(&downloaded)
        .unwrap();
    let mut second = run();
    std::thread::sleep(Duration::from_secs(1));
    end(&mut second);
    assert!(std::fs::read(&program).unwrap() != new);
    drop(hold);

    // It ends by itself, and the new version runs in its place.
    assert!(run().wait().unwrap().success());
    assert!(std::fs::read(&program).unwrap() == new && !downloaded.exists());
    wait("the new version to end", &mut || {
        install::close_running(&program);
        std::fs::remove_file(&program).is_ok()
    });
    std::fs::remove_dir_all(folder).unwrap();
}

/// Started without a server to go to, the test voice says so and ends.
#[test]
fn the_test_voice_needs_a_server() {
    let folder = std::env::temp_dir().join(format!("crate-voiceless-{}", std::process::id()));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_crate-voice"))
        .arg("--test-voice")
        .env("APPDATA", &folder)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("connect to your server first"));
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn what_the_keyboard_does() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    // Of whom nothing is known, not even the country.
    let _bob = join(&runtime, server, "Bob");
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.wait_for("Bob");
    ann.window.get_by_label("Settings").focus();
    ann.look();
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    ann.wait_for("Close settings");
    // Percentages can be typed.
    let sliders = ann.window.get_all_by_role(egui::accesskit::Role::SpinButton);
    let volume = sliders.into_iter().next().expect("a number to change");
    volume.click();
    ann.look();
    ann.window.event(egui::Event::Text("50%".into()));
    ann.look();
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    let c = ann.config();
    assert!([c.volume, c.acre_global_volume].contains(&0.5) || format!("{c:?}").contains("0.5"), "{c:?}");
}

#[test]
fn everything_there_is_to_say_about_the_connection() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let mut ann = Robot::new(Config { password: "sesame".into(), ..Config::default() });
    ann.state.lock().config.server = server.to_string();
    // The game may be there first; and without a name there is no connection.
    let (game, _messages) = std::sync::mpsc::sync_channel(100);
    ann.state.lock().on_game_connected(game);
    let mut network = Network::new(ann.state.clone()).unwrap();
    network.connect();
    ann.wait_for("Enter your name and the server's address first.");
    ann.state.lock().config.name = "Ann".into();
    network.connect();
    ann.wait_for("Disconnect");
    let start = Instant::now();
    while ann.state.lock().online().unwrap().my_channel() != 1 {
        assert!(start.elapsed() < Duration::from_secs(3), "the game's channel");
        std::thread::sleep(Duration::from_millis(5));
    }
    let statistics = ann.window.get_by_label_contains("Connected 0:").rect().center();
    for (drops, text) in [(1, "dropped once"), (3, "dropped 3 times")] {
        ann.state.lock().drops = drops;
        ann.hover(statistics);
        assert!(ann.sees(text), "{text}");
    }
    network.disconnect();
    ann.wait_for("Your name");
    // A server for something else.
    let (other, _stop) = serve_with(&runtime, &[("Lobby", "")]);
    ann.state.lock().config.server = other.to_string();
    network.connect();
    ann.wait_for("This voice server has no channel for the mission");
    network.disconnect();
    ann.wait_for("Your name");
    // Nobody there at all.
    ann.state.lock().config.server = "nobody.invalid".into();
    network.connect();
    ann.wait_for("cannot find");
}

#[test]
fn the_server_may_allow_only_push_to_talk() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = run(&runtime, acre_server::Config { voice_activation: false, ..rules() });
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        activation: Activation::Voice,
        ..Config::default()
    });
    assert!(!ann.sees("No push-to-talk key yet"));
    ann.click("Connect");
    ann.wait_for("Disconnect");
    ann.wait_for("No push-to-talk key yet");
    ann.look(); // that line has moved the buttons
    ann.click("Settings");
    assert!(ann.sees("This server allows only push to talk."));
    ann.click("Voice activation");
    ann.click("Push to talk");
    assert_eq!(ann.config().activation, Activation::Voice, "their own choice, for other servers");

    // Speech alone opens nothing, the key does.
    assert!(!ann.state.lock().microphone_open(true));
    ann.state.lock().talk_key_down = true;
    assert!(ann.state.lock().microphone_open(false));
    ann.state.lock().talk_key_down = false;
    ann.click("Disconnect");
    ann.wait_for("Voice activation");
    assert!(!ann.sees("This server allows only push to talk."));
    assert_eq!(ann.state.lock().activation(), Activation::Voice);
}

#[test]
fn warnings_leave_room_for_the_rest() {
    let mut ann = Robot::new(Config { name: "Ann".into(), ..Config::default() });
    ann.state.lock().warn("Something that takes many words to explain, and therefore more than one line. ".repeat(2));
    ann.look();
    let text = ann.window.get_by_label_contains("Something that").rect();
    let (ok, field) = (ann.window.get_by_label("OK").rect(), ann.window.get_by_label("Connect").rect());
    assert!(text.height() > 30.0 && text.height() < 100.0 && text.right() < ok.left(), "{text:?} {ok:?}");
    assert!(field.top() > text.bottom() && field.bottom() < 700.0, "{field:?}");
}

#[test]
fn administrators_kick_and_ban() {
    let runtime = Runtime::new().unwrap();
    let mut channels = named(&[("Lobby", ""), ("Training", ""), ("Pilots", "")]);
    channels[1].symbol = "🎓".into();
    channels[2].inside = "Training".into();
    let config = acre_server::Config { admin_password: "boss".into(), channels, ..rules() };
    let (server, _stop) = run(&runtime, config);
    let [mut bob, mut eve, mut cat] = ["Bob", "Eve", "Cat"].map(|n| join(&runtime, server, n));
    let mut ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.wait_for("Cat");
    assert!(ann.window.get_by_label("Pilots").rect().left() > ann.window.get_by_label("Training").rect().left() + 10.0);
    ann.window.get_by_label("Bob").click_secondary();
    ann.look();
    assert!(ann.sees("Volume of Bob") && !ann.sees("Kick"));
    ann.window.key_press(egui::Key::Escape);
    ann.look();

    ann.click("Settings");
    ann.type_into("Administrator password", "bass");
    ann.click("Log in");
    ann.wait_for("Wrong administrator password.");
    ann.type_into("Administrator password", "boss");
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    ann.wait_for("Nobody is banned");
    ann.click("Close settings");
    ann.wait_for("administrator");

    let out = |ann: &mut Robot, who: &str, how: &str| {
        ann.window.get_by_label(who).click_secondary();
        ann.look();
        ann.click(how);
        assert!(ann.sees(&format!("{} {who}?", how.trim_end_matches('…'))));
    };
    let why = |who: &mut Dummy| {
        let why = who.wait(|m| if let ToClient::Dismissed(why) = m { Some(why.clone()) } else { None });
        runtime.block_on(why).unwrap()
    };
    out(&mut ann, "Bob", "Kick…");
    ann.click("Cancel");
    assert!(!ann.sees("Kick Bob?"));
    out(&mut ann, "Bob", "Kick…");
    ann.window.get_by_role(egui::accesskit::Role::TextInput).type_text("asleep");
    ann.look();
    ann.window.key_press(egui::Key::Enter);
    ann.look();
    assert_eq!(why(&mut bob), "Ann kicked you from this server: asleep");
    assert!(!ann.sees("Kick Bob?"));
    ann.wait_until_gone("Bob");

    // A menu stays with its person when the list moves.
    let above = join(&runtime, server, "Abe");
    ann.wait_for("Abe");
    ann.window.get_by_label("Cat").click_secondary();
    ann.look();
    assert!(ann.sees("Volume of Cat"));
    drop(above);
    ann.wait_until_gone("Abe");
    ann.look();
    assert!(ann.sees("Volume of Cat") && !ann.sees("Volume of Eve"));
    ann.window.key_press(egui::Key::Escape);
    ann.look();

    for who in ["Eve", "Cat"] {
        out(&mut ann, who, "Ban…");
        if who == "Eve" {
            ann.window.get_by_role(egui::accesskit::Role::TextInput).type_text("rude");
            ann.look();
        }
        ann.click("Ban");
        ann.wait_until_gone(who);
    }
    assert_eq!(why(&mut eve), "Ann banned you from this server: rude");
    assert_eq!(why(&mut cat), "Ann banned you from this server.");
    ann.click("Settings");
    ann.wait_for("by Ann: rude");
    ann.window.get_all_by_label("Lift this ban").next().unwrap().click();
    ann.look();
    let start = Instant::now();
    while ann.sees("Cat") {
        assert!(start.elapsed() < Duration::from_secs(8));
        ann.window.step();
    }
    assert!(ann.sees("Eve"));

    // Administrators are not safe from each other.
    let mut dan = join(&runtime, server, "Dan");
    runtime.block_on(dan.say(&ToServer::Admin("boss".into()))).unwrap();
    let id = ann.state.lock().online().unwrap().id;
    runtime.block_on(dan.say(&ToServer::Order(Order::Kick { id, reason: String::new() }))).unwrap();
    ann.wait_for("Dan kicked you from this server.");
}
