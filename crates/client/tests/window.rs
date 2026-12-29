//! The window, operated by a robot: it finds things by their text, as people do.
#![cfg(windows)]

use acre_client::codec::{Encoder, PACKET};
use acre_client::config::{Activation, Config};
use acre_client::country::Shown;
use acre_client::gui::Stage;
use acre_client::net::{Network, IDENTITY_CHANGED};
use acre_client::state::{Link, Shared, State};
use acre_client::update::{Progress, Status as Update};
use acre_client::window::App;
use acre_client::{gui, install, setup};
use acre_dummy::{endpoint, Dummy};
use acre_proto::{Author, Change, Country, File, Order, Quality, Said, Status, ToClient, ToServer, Voice};
use acre_server::{ChannelConfig, Identity, Server};
use acre_update::Version;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

mod page;
use page::Page;

/// Where WebView2 keeps its files during the tests.
fn window(size: (f64, f64)) -> gui::Options {
    let folder = std::env::temp_dir().join(format!("crate-window-{}", std::process::id()));
    gui::Options { size, smallest: Some((100.0, 100.0)), place: None, theme: None, folder }
}

/// Something with a name, as screen readers see it.
#[derive(Debug)]
struct Thing {
    role: String,
    name: String,
    value: String,
    node: u64,
}

#[derive(Clone, Copy, Debug)]
struct Place {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

struct Robot {
    page: Page,
    state: Shared,
    update: Update,
}

const PATIENCE: Duration = Duration::from_secs(10);

/// Tries again until there is an answer: everything takes a moment to be seen.
fn soon<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(result) = attempt() {
            return result;
        }
        assert!(start.elapsed() < PATIENCE, "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn things(page: &Page) -> Vec<Thing> {
    let tree = page.accessible();
    let text = |v: &Value| v["value"].as_str().map_or_else(String::new, str::to_owned);
    let nodes = tree["nodes"].as_array().unwrap().iter().filter(|n| n["ignored"] != true);
    let thing = |n: &Value| Thing {
        role: text(&n["role"]),
        name: text(&n["name"]),
        value: text(&n["value"]),
        node: n["backendDOMNodeId"].as_u64().unwrap_or(0),
    };
    nodes.map(thing).filter(|t| t.role != "InlineTextBox" && t.role != "RootWebArea").collect()
}

impl Robot {
    fn new(config: Config) -> Self {
        Self::with_program(config, PathBuf::from("nothing.exe"))
    }

    fn with_program(config: Config, program: PathBuf) -> Self {
        Self::with_keys(config, program, || None)
    }

    fn with_keys(config: Config, program: PathBuf, pressed: fn() -> Option<u16>) -> Self {
        let state = State::new(config, None).shared();
        let network = Network::new(state.clone()).unwrap();
        let update = Update::default();
        let mut app = App::new(program, state.clone(), network, update.clone());
        app.pressed = pressed;
        let page = Page::open(Box::new(app), window((420.0, 640.0)), (420, 1200));
        let robot = Self { page, state, update };
        robot.sees("Settings");
        robot
    }

    fn there(&self, text: &str) -> bool {
        things(&self.page).iter().any(|t| t.name.contains(text) || t.value.contains(text))
    }

    fn there_as(&self, role: &str) -> bool {
        things(&self.page).iter().any(|t| t.role == role)
    }

    /// Now or soon.
    fn sees(&self, text: &str) {
        let start = Instant::now();
        while !self.there(text) {
            let all = || things(&self.page).into_iter().map(|t| t.name).collect::<Vec<_>>();
            assert!(start.elapsed() < PATIENCE, "waited for {text:?}, seeing {:?}", all());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn misses(&self, text: &str) {
        soon(&format!("{text:?} to go"), || (!self.there(text)).then_some(()));
    }

    /// The first called exactly so, preferring what can be clicked over the text on it.
    fn find(&self, name: &str) -> Thing {
        soon(&format!("something called {name:?}"), || {
            let mut all: Vec<_> = things(&self.page).into_iter().filter(|t| t.name == name).collect();
            all.sort_by_key(|t| match t.role.as_str() {
                "group" | "dialog" => 2,
                "StaticText" | "LabelText" | "generic" | "heading" => 1,
                _ => 0,
            });
            (!all.is_empty()).then(|| all.remove(0))
        })
    }

    /// Brings it into view, and says where that is.
    fn place_of(&self, thing: &Thing) -> Option<Place> {
        let node = json!({ "backendNodeId": thing.node });
        self.page.try_call("DOM.scrollIntoViewIfNeeded", node.clone())?;
        let model = self.page.try_call("DOM.getBoxModel", node)?;
        let at = |i: usize| model["model"]["border"][i].as_f64().unwrap();
        Some(Place { left: at(0), top: at(1), right: at(4), bottom: at(5) })
    }

    fn place(&self, name: &str) -> Place {
        soon(name, || self.place_of(&self.find(name)))
    }

    fn mouse(&self, kind: &str, (x, y): (f64, f64), button: &str, clicks: u32) {
        let held = u32::from(kind == "mouseMoved" && button == "left");
        let event = json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": held, "clickCount": clicks });
        self.page.call("Input.dispatchMouseEvent", event);
    }

    fn press(&self, p: Place, button: &str, times: u32) {
        let at = ((p.left + p.right) / 2.0, (p.top + p.bottom) / 2.0);
        self.mouse("mouseMoved", at, "none", 0);
        for n in 1..=times {
            self.mouse("mousePressed", at, button, n);
            self.mouse("mouseReleased", at, button, n);
        }
    }

    fn click(&self, name: &str) {
        self.press(self.place(name), "left", 1);
    }

    /// Of several the one furthest down, which is what a dialog brings.
    fn last_place(&self, name: &str) -> Place {
        let last = || things(&self.page).into_iter().rfind(|t| t.name == name && t.role != "StaticText");
        soon(name, || self.place_of(&last()?))
    }

    fn click_until(&self, name: &str, expected: &str) {
        soon(expected, || {
            // It may go at any moment, because of the click before.
            let button = things(&self.page).into_iter().find(|t| t.name == name && t.role == "button");
            if let Some(place) = button.and_then(|b| self.place_of(&b)) {
                self.press(place, "left", 1);
            }
            self.there(expected).then_some(())
        });
    }

    fn double_click(&self, name: &str) {
        self.press(self.place(name), "left", 2);
    }

    fn right_click(&self, name: &str) {
        self.press(self.place(name), "right", 1);
    }

    fn hover(&self, name: &str) {
        self.hover_at(self.place(name));
    }

    fn hover_at(&self, p: Place) {
        self.mouse("mouseMoved", (1.0, 1.0), "none", 0);
        self.mouse("mouseMoved", ((p.left + p.right) / 2.0, (p.top + p.bottom) / 2.0), "none", 0);
    }

    /// Moves a slider to this share of its length.
    fn slide(&self, name: &str, share: f64) {
        let p = self.place(name);
        let y = (p.top + p.bottom) / 2.0;
        self.mouse("mousePressed", ((p.left + p.right) / 2.0, y), "left", 1);
        let to = (p.left + 8.0 + (p.right - p.left - 16.0) * share, y);
        self.mouse("mouseMoved", to, "left", 0);
        self.mouse("mouseReleased", to, "left", 1);
    }

    /// Opens a list and picks something from it.
    fn choose(&self, list: &str, what: &str) {
        self.click(list);
        self.click(what);
        soon(what, || things(&self.page).iter().any(|t| t.name == list && t.value.contains(what)).then_some(()));
    }

    fn key(&self, key: &str, code: u32) {
        let text = if key == "Enter" { "\r" } else { "" };
        for kind in ["keyDown", "keyUp"] {
            let event = json!({ "type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code, "text": text });
            self.page.call("Input.dispatchKeyEvent", event);
        }
    }

    fn enter(&self) {
        self.key("Enter", 13);
    }

    fn escape(&self) {
        self.key("Escape", 27);
    }

    fn write(&self, text: &str) {
        self.page.call("Input.insertText", json!({ "text": text }));
    }

    fn type_into(&self, field: &str, text: &str) {
        self.click(field);
        self.write(text);
    }

    fn config(&self) -> Config {
        self.state.lock().config.clone()
    }

    fn until(&self, what: &str, condition: impl Fn(&Config) -> bool) {
        soon(what, || condition(&self.config()).then_some(()));
    }
}

/// WebView2 holds on to its files a little longer than the program runs.
fn clear(folder: &std::path::Path) {
    soon("an empty folder", || (!folder.exists() || std::fs::remove_dir_all(folder).is_ok()).then_some(()));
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

    let ann = Robot::new(Config { password: "sesame".into(), country: Shown::Nothing, ..Config::default() });
    for text in ["No push-to-talk key yet", "Waiting for Arma 3", "Push to talk"] {
        ann.sees(text);
    }
    ann.click("Connect"); // not possible without a name
    ann.type_into("Your name", "Ann");
    ann.type_into("Server", &server.to_string());
    ann.click("Connect when started");
    ann.until("the switch", |c| c.connect_on_start && c.name == "Ann" && c.server == server.to_string());
    assert!(ann.there("Your name"));
    ann.click("Server");
    // The page learns a moment later that there is all it needs.
    soon("the button", || (ann.page.ask("document.querySelector('[type=submit]').disabled") == false).then_some(()));
    ann.enter();
    ann.sees("Disconnect");
    for text in ["Lobby", "ACRE", "Staff (password)", "Ann", "Bob", "Cat", "in game", "mic off", "sound off"] {
        ann.sees(text);
    }
    assert!(!ann.there("First connection to"));
    ann.sees("Connected 0:0");
    ann.sees("Loss out 0.0%");
    assert_eq!(ann.config().known_servers.len(), 1);
    assert_eq!(
        soon("the title", || Some(ann.page.window.title().unwrap()).filter(|t| t != "CRATE")),
        "CRATE - Our server"
    );

    // Flags are to the left of the names, signals at the right edge.
    for (name, country, grade) in [
        ("Bob", "Norway", "Good connection"),
        ("Cat", "Sweden", "Some packet loss"),
        ("Dan", "Germany", "Bad connection"),
    ] {
        let (name, country, bars) = (ann.place(name), ann.place(country), ann.last_place(grade));
        assert!(country.right < name.left && name.right < bars.left && bars.right > 380.0, "{country:?} {bars:?}");
        assert!((country.top + country.bottom - bars.top - bars.bottom).abs() < 6.0, "{country:?} {bars:?}");
        ann.hover_at(bars);
        ann.sees("Loss 0.0% out");
        ann.sees("Ping 25 ms");
    }
    assert_eq!(things(&ann.page).iter().filter(|t| t.name == "25 ms" && t.role == "StaticText").count(), 3);
    ann.hover("Loss out 0.0%");
    ann.sees("The connection has not dropped.");

    // Bob is too quiet.
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    ann.slide("Volume of Bob", 0.0);
    ann.until("silence", |c| c.people.get("Bob").is_some_and(|v| *v < 0.2));
    ann.click("Reset");
    ann.until("nothing special", |c| c.people.is_empty());
    ann.misses("Volume of Bob");
    ann.state.lock().config.people.insert("Bob".into(), 0.0);
    ann.sees("silenced by you");

    // Bob says something.
    let mut encoder = Encoder::new().unwrap();
    for sequence in 0..8 {
        let voice = Voice { sequence, last: false, opus: encoder.encode(&[500; PACKET]).into() };
        others[0].connection.send_datagram(voice.to_server()).unwrap();
    }
    let id = others[0].id;
    soon("Bob to talk", || {
        ann.state.lock().render(&mut [0; 960], 2);
        ann.state.lock().is_talking(id).then_some(())
    });
    soon("his row to say so", || (ann.page.ask("document.querySelectorAll('.talking').length") == 1).then_some(()));

    // Other channels: one open, one with a password.
    let arrive = |channel: u16| {
        let there = || (ann.state.lock().online().unwrap().my_channel() == channel).then_some(());
        soon(&format!("channel {channel}"), there);
    };
    ann.double_click("ACRE");
    arrive(1);
    ann.double_click("Staff");
    ann.sees("Password for Staff");
    ann.click("Cancel");
    ann.misses("Password for Staff");
    ann.double_click("Staff");
    ann.sees("Password for Staff");
    ann.write("wrong");
    ann.press(ann.last_place("Join"), "left", 1);
    ann.sees("Wrong password for channel");
    ann.click("OK");
    ann.misses("Wrong password for channel");
    ann.double_click("Staff");
    ann.sees("Password for Staff");
    ann.write("secret");
    ann.enter();
    arrive(2);
    ann.misses("Password for Staff");
    // Being there already, there is nothing to ask.
    let here = "document.querySelector('[aria-current]').textContent.startsWith('Staff')";
    soon("the page to know", || (ann.page.ask(here) == true).then_some(()));
    ann.double_click("Staff");
    assert!(!ann.there("Password for Staff"));

    // The other way to change channels.
    ann.hover("Lobby");
    ann.click("Join");
    arrive(0);

    ann.click("Mute mic");
    ann.sees("Mic is off");
    ann.click("Mute sound");
    ann.sees("Sound is off");
    assert!(ann.state.lock().microphone_muted && ann.state.lock().sound_muted);
    ann.click("Disconnect");
    ann.sees("Your name");
}

#[test]
fn every_setting() {
    static PRESSED: AtomicU16 = AtomicU16::new(0);
    let config = Config {
        name: "Ann".into(),
        microphone: Some("a headset long gone".into()),
        speakers: Some("another one".into()),
        country: Shown::Nothing,
        ..Config::default()
    };
    let pressed = || Some(PRESSED.load(Ordering::Relaxed)).filter(|k| *k > 0);
    let ann = Robot::with_keys(config, "nothing.exe".into(), pressed);
    ann.type_into("Password", "a test");
    ann.until("the password", |c| c.password == "a test");
    ann.click("Settings");
    ann.click("General");
    ann.sees(&format!("CRATE {}", acre_update::CURRENT));
    ann.click("Audio");
    ann.sees("Unplugged (using default)");
    ann.choose("Microphone", "Windows default");
    ann.until("the microphone", |c| c.microphone.is_none());
    ann.choose("Speakers", "Windows default");
    ann.until("the speakers", |c| c.speakers.is_none());

    for (label, value) in [
        ("Automatic volume", (|c| c.automatic_gain) as fn(&Config) -> bool),
        ("Remove background noise", |c| c.noise_suppression),
        ("Remove echo", |c| c.echo_cancellation),
        ("Move to the ACRE channel when Arma connects", |c| c.follow_game),
        ("Install updates automatically", |c| c.automatic_updates),
    ] {
        ann.click(if label.contains("Arma") || label.contains("updates") { "General" } else { "Audio" });
        let before = value(&ann.config());
        assert_eq!(before, label != "Remove echo", "{label}");
        ann.click(label);
        ann.until(label, |c| value(c) != before);
        if label == "Automatic volume" {
            // Moves the others down.
            ann.sees("Mic volume");
        }
    }
    ann.click("Audio");
    ann.slide("Voice volume", 0.0);
    ann.until("silence", |c| c.volume < 0.1);
    ann.slide("Mic volume", 1.0);
    ann.until("a loud microphone", |c| c.microphone_gain > 3.8);
    // Percentages can be typed, and nonsense changes nothing.
    for (text, share) in [("50%", 0.5), ("much", 0.5), ("999", 2.0)] {
        ann.click("Voice volume in percent");
        ann.write(text);
        ann.enter();
        ann.until(text, |c| c.volume == share);
        ann.sees(&format!("{}%", share * 100.0));
    }

    ann.click("Talking");
    ann.click("Voice activation");
    ann.until("voice activation", |c| c.activation == Activation::Voice);
    ann.slide("Sensitivity", 1.0);
    ann.until("a keen ear", |c| c.voice_threshold < 0.1);
    ann.misses("Hears speech");
    ann.state.lock().input_speech = 1.0;
    ann.state.lock().input_level = 0.5;
    ann.sees("Hears speech");
    ann.click("Push to talk");
    ann.misses("Sensitivity");

    // Keys, in the order talk, microphone, sound.
    let press = |key: u16| {
        // Whatever chose this button is not the key meant.
        PRESSED.store(13, Ordering::Relaxed);
        ann.click("Choose…");
        ann.sees("Press a key");
        PRESSED.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        PRESSED.store(key, Ordering::Relaxed);
        // The page leaves it alone.
        ann.key(" ", 32);
        ann.misses("Press a key");
        PRESSED.store(0, Ordering::Relaxed);
    };
    press(0x1b);
    assert_eq!(ann.config().talk_key, None, "Esc cancels");
    for _ in 0..3 {
        press(86);
    }
    let c = ann.config();
    assert_eq!([c.talk_key, c.mute_microphone_key, c.mute_sound_key], [Some(86); 3]);
    ann.click("Clear");
    ann.until("no key", |c| c.talk_key.is_none() && c.mute_sound_key == Some(86));

    ann.click("General");
    ann.choose("Flag", "Albania");
    ann.until("a flag", |c| c.country == Shown::Chosen("AL".into()));
    ann.choose("Flag", "None");
    ann.until("no flag", |c| c.country == Shown::Nothing);

    let version = Version::parse("9.8.7").unwrap();
    for (progress, text) in [
        (Progress::Latest, "the latest version"),
        (Progress::Downloading(version), "Downloading 9.8.7"),
        (Progress::Ready(version), "9.8.7 is ready"),
        (Progress::Failed("no network".into()), "No update: no network"),
    ] {
        *ann.update.lock() = progress;
        ann.sees(text);
    }
    ann.click("Close settings");
    ann.misses("Install updates automatically");
}

#[test]
fn in_the_game() {
    let config = Config { name: "Ann".into(), talk_key: Some(86), ..Config::default() };
    let ann = Robot::new(config);
    let (game, _messages) = std::sync::mpsc::sync_channel(100);
    ann.state.lock().on_game_connected(game);
    ann.state.lock().on_game_message("getPluginVersion:,");
    ann.state.lock().on_game_message("getVOIPServerName:");
    // An icon next to the button for the microphone, and more when pointed at.
    soon("the version", || ann.state.lock().engine.mod_version().map(drop));
    let known = format!("Arma 3 connected, ACRE2 {}", ann.state.lock().engine.mod_version().unwrap());
    ann.sees(&known);
    assert_eq!(ann.page.ask("document.body.innerText.includes('ACRE2')"), false);
    ann.hover(&known);
    soon("an explanation", || ann.there_as("tooltip").then_some(()));
    assert_eq!(ann.page.ask("document.querySelector('[role=tooltip]').textContent"), known);
    ann.hover("Ann");
    soon("no explanation", || (!ann.there_as("tooltip")).then_some(()));
    // Everything has room in the smallest window too.
    for width in [420, 340] {
        ann.page.resize(width, 800);
        soon("the new size", || (ann.page.ask("innerWidth") == width).then_some(()));
        let (game, mic, name) = (ann.place(&known), ann.place("Mute mic"), ann.place("Ann"));
        assert!(
            name.right <= game.left && game.right <= mic.left && mic.left - game.right < 10.0,
            "{name:?} {game:?} {mic:?}"
        );
        let last = ann.place("Settings").right;
        assert!(last <= f64::from(width) && ann.page.ask("document.querySelector('.who strong').scrollWidth <= document.querySelector('.who strong').clientWidth") == true, "at {width}");
    }
    ann.state.lock().transmitting = true;
    for (start, text) in [
        ("startRadioSpeaking:R,", "Talking on the radio"),
        ("startIntercomSpeaking:,", "Talking on the intercom"),
        ("startZeusSpeaking:,", "Talking as Zeus"),
    ] {
        ann.state.lock().engine.on_voice_connected(1);
        ann.state.lock().on_game_message(start);
        ann.sees(text);
        ann.state.lock().on_game_message(&start.replace("start", "stop"));
        ann.misses(text);
    }
    ann.find("Talking");

    // An update must not interrupt.
    let ready = Progress::Ready(Version::parse("9.8.7").unwrap());
    *ann.update.lock() = ready.clone();
    ann.hover("Restart now");
    ann.sees("Not while Arma is connected");
    ann.click("Restart now");
    // Not even if the page asked for it.
    ann.page.ask("__TAURI_INTERNALS__.invoke('act', { action: 'restart' })");
    assert_eq!(*ann.update.lock(), ready);
}

#[test]
fn trouble_with_the_connection() {
    let runtime = Runtime::new().unwrap();
    let (server, stop) = serve(&runtime);
    // Someone else is there now.
    let known = std::collections::BTreeMap::from([(server.to_string(), "0".repeat(64))]);
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        known_servers: known,
        ..Config::default()
    });
    ann.click("Connect");
    ann.sees(IDENTITY_CHANGED);
    ann.click("Trust the new identity");
    ann.sees("Disconnect");

    // The server goes away.
    drop(stop);
    ann.sees("Connection lost. Reconnecting in");
    // Something in its place that says nothing, so that an attempt takes its time.
    let _silent = soon("the address", || std::net::UdpSocket::bind(server).ok());
    ann.click("Now");
    ann.sees("onnecting to 127.0.0.1");
    ann.click_until("Cancel", "Your name");

    // On the way back.
    ann.state.lock().drops = 1;
    ann.state.lock().link = Link::Connecting;
    ann.sees("Reconnecting to 127.0.0.1");

    // Never been there.
    ann.state.lock().drops = 0;
    ann.state.lock().link = Link::Connecting;
    ann.sees("Connecting to 127.0.0.1");
    ann.state.lock().retry_at = Some(Instant::now() + Duration::from_secs(5));
    ann.sees("No connection yet. Trying again in 5 s");
    ann.click("Cancel");
    ann.sees("Your name");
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

    let ann = Robot::with_program(Config { name: "Ann".into(), ..Config::default() }, program.clone());
    *ann.update.lock() = Progress::Ready(Version::parse("999.0.0").unwrap());
    ann.sees("CRATE 999.0.0 is ready");
    ann.click("Restart now");
    // Its window closes.
    soon("the update", || (!new.exists() && ann.page.ended()).then_some(()));
    assert!(!new.exists() && std::fs::read(&program).unwrap() == std::fs::read(&system).unwrap());
    // One that is no program at all.
    std::fs::write(&new, "nonsense").unwrap();
    let ann = Robot::with_program(Config { name: "Ann".into(), ..Config::default() }, program.clone());
    *ann.update.lock() = Progress::Ready(Version::parse("999.0.0").unwrap());
    ann.click("Restart now");
    soon("an explanation", || matches!(&*ann.update.lock(), Progress::Failed(_)).then_some(()));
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
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.sees("Player 118");
    // How long the page is busy with one change after the other.
    ann.page.call("Performance.enable", json!({}));
    let busy = || {
        let all = ann.page.call("Performance.getMetrics", json!({}));
        let all = all["metrics"].as_array().unwrap().clone();
        all.iter().find(|m| m["name"] == "TaskDuration").unwrap()["value"].as_f64().unwrap()
    };
    let before = busy();
    for n in 0..20 {
        ann.state.lock().set_muted(n % 2 == 0, false);
        ann.sees(if n % 2 == 0 { "Mic is off" } else { "Mute mic" });
    }
    let one = (busy() - before) / 20.0;
    println!("one change: {:.1} ms", one * 1000.0);
    assert!(one < 0.1, "{one}");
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
        installing(results)
    };
    let sees = |page: &Page, text: &str| {
        soon(text, || things(page).iter().any(|t| t.name.contains(text)).then_some(()));
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let page = install(Some(Err(anyhow::anyhow!("the disk is full"))));
            sees(&page, "Installing…");
            sees(&page, "Could not install: the disk is full");
            // It may be gone before it can answer.
            page.try_call("Runtime.evaluate", json!({ "expression": "document.querySelector('button').click()" }));
            soon("the end", || page.ended().then_some(()));
        });
        scope.spawn(|| sees(&install(Some(Ok(PathBuf::from("missing.exe")))), "missing.exe is missing"));
        scope.spawn(|| sees(&install(None), "stopped unexpectedly"));
        scope.spawn(|| {
            let (_working, results) = std::sync::mpsc::channel();
            let page = installing(results);
            std::thread::sleep(Duration::from_millis(2500));
            sees(&page, "Installing…"); // it takes as long as it takes
            // Not every window has pictures, or more to tell.
            for name in ["1", "x"] {
                let gone = format!("new Promise((done) => {{ const i = new Image(); i.onerror = () => done('gone'); i.onload = () => done('there'); i.src = 'http://picture.localhost/{name}'; }})");
                assert_eq!(page.ask(&gone), "gone");
            }
            assert_eq!(page.ask("__TAURI_INTERNALS__.invoke('more')"), Value::Null);
            let (_never, results) = std::sync::mpsc::channel();
            setup::Window::new(results).dropped(vec![PathBuf::from("nowhere to put it")]);
        });
    });
}

fn installing(results: std::sync::mpsc::Receiver<anyhow::Result<PathBuf>>) -> Page {
    Page::open(Box::new(setup::Window::new(results)), window((300.0, 320.0)), (300, 320))
}

/// Others may have the same title.
fn window_of(process: u32, title: &[u16]) -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
    let none = std::ptr::null_mut();
    let mut window = none;
    loop {
        window = unsafe { FindWindowExW(none, window, std::ptr::null(), title.as_ptr()) };
        let mut owner = 0;
        if window.is_null() || (unsafe { GetWindowThreadProcessId(window, &mut owner) } != 0 && owner == process) {
            return Some(window).filter(|w| !w.is_null());
        }
    }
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
        command.env("LOCALAPPDATA", &root);
        command.env("CRATE_PIPES", format!("crate_itself_{}", std::process::id())).spawn().unwrap()
    };
    // Something is where it belongs.
    std::fs::write(root.join("CRATE"), "").unwrap();
    assert!(!run(&setup, &["--quiet"]).wait().unwrap().success());
    std::fs::remove_file(root.join("CRATE")).unwrap();
    // As by a double-click: this shows a window, and starts what it has installed.
    let mut first = run(&setup, &[]);
    assert!(first.wait().unwrap().success());
    let program = root.join("CRATE").join(install::PROGRAM);
    assert!(program.exists() && root.join("CRATE.lnk").exists());
    soon("what it has started", || install::show_running(&program).then_some(()));
    install::close_running(&program);
    assert!(!install::show_running(&program), "it did not close");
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
    assert!(second.try_wait().unwrap().is_none(), "it is running");
    std::fs::remove_dir(&text).unwrap();
    // It has to be recognised whatever the server is called.
    let title: Vec<u16> = "CRATE - Our server\0".encode_utf16().collect();
    let window = soon("the title", || window_of(second.id(), &title));
    // Starting it again only brings it back.
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, ShowWindow, SW_MINIMIZE};
    unsafe { ShowWindow(window, SW_MINIMIZE) };
    assert!(unsafe { IsIconic(window) } != 0);
    assert!(run(&program, &[]).wait().unwrap().success());
    assert!(second.try_wait().unwrap().is_none(), "one is enough");
    soon("the window", || (unsafe { IsIconic(window) } == 0).then_some(()));

    // Installing over it closes it first.
    assert!(run(&setup, &["--quiet"]).wait().unwrap().success());
    let start = Instant::now();
    while second.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "it did not close");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(second.wait().unwrap().success());
    // Where it was, for the next time.
    let place = Config::load(&settings.join("config.toml")).0.window.expect("a place");
    assert!((place.width - 420.0).abs() < 2.0 && !place.maximized, "{place:?}");
    assert!(run(&program, &["--uninstall", "--quiet"]).wait().unwrap().success());
    assert!(!root.join("CRATE").exists() && !root.join("CRATE.lnk").exists());
    clear(&root);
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
        command.env("LOCALAPPDATA", &folder);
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
    wait("the download", &mut || downloaded.exists());
    let end = |child: &mut std::process::Child| {
        wait("the end", &mut || {
            install::close_running(&program);
            child.try_wait().unwrap().is_some()
        });
        assert!(child.wait().unwrap().success());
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
    clear(&folder);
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
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.sees("Bob");
    // This is no page to reload.
    ann.page.ask("window.mark = 1");
    ann.key("F5", 116);
    let print = json!({ "type": "keyDown", "key": "p", "code": "KeyP", "windowsVirtualKeyCode": 80, "modifiers": 2 });
    ann.page.call("Input.dispatchKeyEvent", print);
    // Nor one with a menu of its own, nor to go back in.
    ann.right_click("Lobby");
    ann.press(ann.place("Lobby"), "back", 1);
    // An explanation where there is no room below.
    ann.hover("Mute mic");
    soon("an explanation", || ann.there_as("tooltip").then_some(()));
    ann.page.ask("document.documentElement.dispatchEvent(new Event('pointerleave'))");
    soon("no explanation", || (!ann.there_as("tooltip")).then_some(()));

    let focus = |what: &str| ann.page.ask(&format!("document.querySelector('{what}').focus()"));
    // The menu key on a person.
    focus(".person[tabindex]");
    ann.page.ask(
        "document.activeElement.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))",
    );
    ann.sees("Volume of Bob");
    ann.escape();
    ann.misses("Volume of Bob");
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    ann.click("Lobby");
    ann.misses("Volume of Bob");
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    ann.page.ask("dispatchEvent(new Event('blur'))");
    ann.misses("Volume of Bob");

    focus(".dock button:last-child");
    ann.enter();
    ann.sees("Close settings");
    focus(".bar button");
    ann.enter();
    ann.misses("Close settings");
    assert_eq!(ann.page.ask("window.mark"), 1);
}

#[test]
fn everything_there_is_to_say_about_the_connection() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let ann = Robot::new(Config { password: "sesame".into(), ..Config::default() });
    ann.state.lock().config.server = server.to_string();
    // The game may be there first; and without a name there is no connection.
    let (game, _messages) = std::sync::mpsc::sync_channel(100);
    ann.state.lock().on_game_connected(game);
    let mut network = Network::new(ann.state.clone()).unwrap();
    network.connect();
    ann.sees("Enter your name and the server's address first.");
    ann.state.lock().config.name = "Ann".into();
    network.connect();
    ann.sees("Disconnect");
    let start = Instant::now();
    while ann.state.lock().online().unwrap().my_channel() != 1 {
        assert!(start.elapsed() < Duration::from_secs(3), "the game's channel");
        std::thread::sleep(Duration::from_millis(5));
    }
    for (drops, text) in [(1, "dropped once"), (3, "dropped 3 times")] {
        ann.state.lock().drops = drops;
        std::thread::sleep(Duration::from_millis(300));
        ann.hover("Loss out 0.0%");
        ann.sees(text);
    }
    network.disconnect();
    ann.sees("Your name");
    // A server for something else.
    let (other, _stop) = serve_with(&runtime, &[("Lobby", "")]);
    ann.state.lock().config.server = other.to_string();
    network.connect();
    ann.sees("This voice server has no channel for the mission");
    network.disconnect();
    ann.sees("Your name");
    // Nobody there at all.
    ann.state.lock().config.server = "nobody.invalid".into();
    network.connect();
    ann.sees("cannot find");
}

#[test]
fn the_server_may_allow_only_push_to_talk() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = run(&runtime, acre_server::Config { voice_activation: false, ..rules() });
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        activation: Activation::Voice,
        ..Config::default()
    });
    assert!(!ann.there("No push-to-talk key yet"));
    ann.click("Connect");
    ann.sees("Disconnect");
    ann.click("No push-to-talk key yet: choose one in Settings.");
    ann.sees("This server allows only push to talk.");
    ann.click("Voice activation");
    ann.click("Push to talk");
    assert_eq!(ann.config().activation, Activation::Voice, "their own choice, for other servers");

    // Speech alone opens nothing, the key does.
    assert!(!ann.state.lock().microphone_open(true));
    ann.state.lock().talk_key_down = true;
    assert!(ann.state.lock().microphone_open(false));
    ann.state.lock().talk_key_down = false;
    // The connection may end while they are open.
    ann.page.ask("__TAURI_INTERNALS__.invoke('act', { action: 'disconnect' }); 0");
    ann.misses("This server allows only push to talk.");
    ann.sees("Voice activation");
    assert_eq!(ann.state.lock().activation(), Activation::Voice);
}

/// Whoever types fast and goes on at once must not see or save anything older.
#[test]
fn nothing_typed_is_lost() {
    let ann = Robot::new(Config::default());
    ann.page.ask(
        "window.wrong = []; window.typed = ['', ''];
        window.fields = [...document.querySelectorAll('.field input')].slice(0, 2);
        window.check = () => fields.forEach((f, i) => f.value !== typed[i] && wrong.push([f.value, typed[i]]));
        window.type = async (text, pause) => {
            for (const [i, field] of fields.entries()) {
                field.focus();
                field.value = typed[i] = text;
                field.dispatchEvent(new Event('input'));
                field.blur();
                for (let n = 0; n < pause; n++) { await new Promise((done) => setTimeout(done, 1)); check(); }
            }
        }; 0",
    );
    let letters = "abcdefghijklmnopqrstuvwxyz".repeat(3);
    for n in 0..60 {
        ann.page.ask(&format!("type('{}', {})", &letters[..=n], n % 4));
    }
    ann.until("the last of it", |c| c.name.len() == 60 && c.server.len() == 60);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(ann.config().name.len(), 60, "and nothing older after it");
    assert_eq!(ann.page.ask("check(), wrong"), json!([]));
}

/// WebView2 loads the page again after a crash. What the lost one was still waiting for
/// must not be missing in the new one.
#[test]
fn a_new_page_misses_nothing() {
    let ann = Robot::new(Config::default());
    for n in 0..5 {
        ann.page.reload();
        ann.sees("Settings");
        ann.state.lock().microphone_muted = n % 2 == 0;
        ann.sees(if n % 2 == 0 { "Mic is off" } else { "Mute mic" });
    }
    // Nobody writes in the new one yet, so the keys are for talking again.
    ann.click("Your name");
    soon("writing", || ann.state.lock().typing.then_some(()));
    ann.page.reload();
    soon("no more writing", || (!ann.state.lock().typing).then_some(()));
}

#[test]
fn warnings_leave_room_for_the_rest() {
    let ann = Robot::new(Config { name: "Ann".into(), ..Config::default() });
    ann.state.lock().warn("Something that takes many words to explain, and therefore more than one line. ".repeat(2));
    ann.sees("Something that");
    let area = |what: &str| {
        let b = format!(
            "(b => [b.left, b.top, b.right, b.bottom])(document.querySelector('{what}').getBoundingClientRect())"
        );
        let b = ann.page.ask(&b);
        let [left, top, right, bottom] = [0, 1, 2, 3].map(|i| b[i].as_f64().unwrap());
        Place { left, top, right, bottom }
    };
    let (text, ok, field) = (area(".news.fair p"), ann.place("OK"), ann.place("Connect"));
    let height = text.bottom - text.top;
    assert!(height > 30.0 && height < 100.0 && text.right <= ok.left, "{text:?} {ok:?}");
    assert!(field.top > text.bottom && field.bottom < 700.0, "{field:?}");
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
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.sees("Cat");
    let left =
        |n: usize| ann.page.ask(&format!("document.querySelectorAll('.name')[{n}].getBoundingClientRect().left"));
    let [training, pilots] = [1, 2].map(|n| left(n).as_f64().unwrap());
    assert!(pilots > training + 10.0, "what is inside is further right");
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    assert!(!ann.there("Kick"));
    ann.escape();

    ann.click("Settings");
    ann.click("Role");
    ann.sees("None");
    assert!(!ann.there("Nobody is banned"));
    ann.type_into("Password for a role", "bass");
    ann.click("Log in");
    ann.sees("Wrong password.");
    ann.type_into("Password for a role", "boss");
    ann.enter();
    ann.sees("Your role is now Administrator.");
    ann.sees("Nobody is banned");
    ann.click("Close settings");
    ann.misses("Close settings");

    let out = |ann: &Robot, who: &str, how: &str| {
        ann.right_click(who);
        ann.click(how);
        ann.sees(&format!("{} {who}?", how.trim_end_matches('…')));
    };
    let why = |who: &mut Dummy| {
        let why = who.wait(|m| if let ToClient::Dismissed(why) = m { Some(why.clone()) } else { None });
        runtime.block_on(why).unwrap()
    };
    out(&ann, "Bob", "Kick…");
    ann.click("Cancel");
    ann.misses("Kick Bob?");
    out(&ann, "Bob", "Kick…");
    ann.write("asleep");
    ann.enter();
    assert_eq!(why(&mut bob), "Ann kicked you from this server: asleep");
    ann.misses("Kick Bob?");
    ann.misses("Bob");

    // A menu goes with its person, and stays with them when the list moves.
    let gone = join(&runtime, server, "Gus");
    ann.right_click("Gus");
    ann.sees("Volume of Gus");
    drop(gone);
    ann.misses("Volume of Gus");
    let above = join(&runtime, server, "Abe");
    ann.sees("Abe");
    ann.right_click("Cat");
    ann.sees("Volume of Cat");
    drop(above);
    ann.misses("Abe");
    ann.sees("Volume of Cat");
    assert!(!ann.there("Volume of Eve"));
    ann.escape();

    for who in ["Eve", "Cat"] {
        out(&ann, who, "Ban…");
        if who == "Eve" {
            ann.write("rude");
        }
        ann.click("Ban");
        ann.misses(who);
    }
    assert_eq!(why(&mut eve), "Ann banned you from this server: rude");
    assert_eq!(why(&mut cat), "Ann banned you from this server.");
    ann.click("Settings");
    ann.sees("by Ann: rude");
    ann.click("Lift this ban");
    ann.misses("Cat");
    assert!(ann.there("Eve"));

    // Administrators are not safe from each other.
    let mut dan = join(&runtime, server, "Dan");
    runtime.block_on(dan.say(&ToServer::Admin("boss".into()))).unwrap();
    let id = ann.state.lock().online().unwrap().id;
    runtime.block_on(dan.say(&ToServer::Order(Order::Kick { id, reason: String::new() }))).unwrap();
    ann.sees("Dan kicked you from this server.");
}

/// By somebody else, on the first day there was.
fn said(author: u64, text: &str) -> Said {
    Said {
        number: 1,
        author: Author { number: author, name: "Bob".into() },
        role: String::new(),
        to: None,
        at: 86_400,
        old: false,
        text: text.into(),
        files: Vec::new(),
        reactions: Vec::new(),
        edited: false,
        deleted: None,
    }
}

/// Everything written that arrives: for whom, and the text.
fn written(runtime: &Runtime, who: &mut Dummy) -> (Option<u16>, String) {
    let said = who.wait(|m| if let ToClient::Said(s) = m { Some((s.to, s.text.clone())) } else { None });
    runtime.block_on(said).unwrap()
}

#[test]
fn people_write_to_each_other() {
    static VISITED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let runtime = Runtime::new().unwrap();
    let mut channels = named(&[("Lobby", ""), ("ACRE", "")]);
    channels[1].symbol = "📻".into();
    let (server, _stop) = run(&runtime, acre_server::Config { channels, ..rules() });
    let mut bob = join(&runtime, server, "Bob");
    let write = |who: &mut Dummy, to, text: &str| {
        runtime.block_on(who.say(&ToServer::Say { to, text: text.into(), files: vec![] })).unwrap();
    };
    runtime.block_on(bob.say(&ToServer::Modern)).unwrap();
    write(&mut bob, None, "Slots are open");
    written(&runtime, &mut bob);

    let config =
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() };
    let state = State::new(config, None).shared();
    let mut app =
        App::new("nothing.exe".into(), state.clone(), Network::new(state.clone()).unwrap(), Update::default());
    app.browse = |address| VISITED.lock().unwrap().push(address.to_owned());
    let ann =
        Robot { page: Page::open(Box::new(app), window((420.0, 640.0)), (420, 700)), state, update: Update::default() };
    ann.click("Connect");
    ann.sees("Bob");
    let count = |what: &str| ann.page.ask(&format!("document.querySelectorAll('{what}').length"));
    let id = ann.state.lock().online().unwrap().id;

    // What was there before is no news.
    soon("the first message", || (ann.state.lock().chat.channel.lines.len() == 1).then_some(()));
    assert!(ann.there("Chat") && !ann.there("new)"));
    write(&mut bob, None, "Radio plan:\nAlpha 1\nBravo 2");
    ann.sees("Chat (1 new)");
    ann.click("Chat (1 new)");
    ann.sees("Slots are open");
    ann.sees("Radio plan:");
    soon("it to be read", || (ann.state.lock().chat.channel.unread == 0).then_some(()));
    assert_eq!((count(".message"), count(".by")), (json!(2), json!(1)), "one after the other, one name");

    // Writing: letters are no keys to talk with then.
    soon("the focus", || ann.state.lock().typing.then_some(()));
    written(&runtime, &mut bob);
    ann.enter();
    ann.write("I take");
    let line = json!({ "type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r", "modifiers": 8 });
    ann.page.call("Input.dispatchKeyEvent", line);
    ann.write("Alpha");
    ann.enter();
    assert_eq!(written(&runtime, &mut bob), (None, "I take\nAlpha".into()));
    soon("our own message", || (count(".message.mine") == 1).then_some(()));
    assert_eq!(ann.page.ask("document.querySelector('textarea').value"), "");

    // Addresses open in the browser, and only those of pages.
    write(&mut bob, None, "See https://example.org/a?b=1. Not <b>this</b> file:///c:/x.exe");
    ann.click("https://example.org/a?b=1");
    soon("the browser", || (*VISITED.lock().unwrap() == ["https://example.org/a?b=1"]).then_some(()));
    assert_eq!((count(".message a"), count(".message b")), (json!(1), json!(0)));
    for bad in ["file:///c:/windows/system32/calc.exe", "calculator:", "javascript:alert(1)", "\\\\\\\\server\\\\x", ""]
    {
        ann.page.ask(&format!("__TAURI_INTERNALS__.invoke('act', {{ action: {{ open_link: \"{bad}\" }} }})"));
    }
    assert_eq!(VISITED.lock().unwrap().len(), 1);

    // In private. What is not finished yet stays with its conversation.
    ann.click("Message to Lobby");
    ann.write("half a");
    write(&mut bob, Some(id), "psst");
    ann.sees("Bob (1 new)");
    ann.click("Bob (1 new)");
    ann.sees("psst");
    ann.sees("Message to Bob");
    ann.misses("Slots are open");
    ann.write("yes?");
    ann.click("Send");
    let private = |who: &mut Dummy| soon("an answer", || Some(written(&runtime, who)).filter(|w| w.1 == "yes?"));
    assert_eq!(private(&mut bob).0, Some(bob.id));
    ann.press(ann.place("Lobby"), "left", 1);
    ann.sees("Slots are open");
    assert_eq!(ann.page.ask("document.querySelector('textarea').value"), "half a");
    ann.click("Close Bob");
    ann.misses("Close Bob");

    // Back to the channels, and from there to somebody.
    ann.click("Chat");
    ann.misses("Slots are open");
    soon("no more writing", || (!ann.state.lock().typing).then_some(()));
    ann.right_click("Bob");
    ann.click("Message");
    ann.sees("Message to Bob");
    ann.click("Close Bob");
    ann.sees("Message to Lobby");
    // Settings are in front of it, where nothing else can be clicked.
    ann.click("Settings");
    ann.sees("Close settings");
    ann.misses("Message to Lobby");
    write(&mut bob, None, "Behind them");
    soon("news", || (ann.state.lock().chat.channel.unread == 1).then_some(()));
    // A click beside them closes them, one in them does not.
    ann.press(ann.place("Audio"), "left", 1);
    ann.page.ask("document.querySelector('dialog').dispatchEvent(new PointerEvent('pointerdown', { clientX: 210, clientY: 350, bubbles: true }))");
    ann.sees("Close settings");
    ann.press(Place { left: 200.0, right: 220.0, top: 2.0, bottom: 6.0 }, "left", 1);
    ann.misses("Close settings");
    ann.sees("Message to Lobby");
    soon("it to be read", || (ann.state.lock().chat.channel.unread == 0).then_some(()));
    ann.click("Settings");
    ann.sees("Close settings");
    // For what they are about, there is an explanation in front of them.
    ann.hover("Remove echo");
    soon("an explanation", || ann.there_as("tooltip").then_some(()));
    let top = "(({ left, top }) => document.elementsFromPoint(left + 5, top + 5).length)(document.querySelector('.tip').getBoundingClientRect())";
    assert!(ann.page.ask(top).as_u64() > Some(0));
    assert_eq!(ann.page.ask("document.querySelector('.tip').matches(':popover-open')"), true);
    ann.escape();
    ann.misses("Close settings");

    ann.page.ask("dispatchEvent(new Event('focus'))");
    ann.click("Hide chat");
    ann.misses("Message to Lobby");
    assert!(!ann.config().chat_open);

    // With more room it is not instead of the channels.
    ann.click("Chat");
    ann.sees("Message to Lobby");
    ann.page.resize(900, 700);
    soon("both", || (count(".both .channels") == 1 && count(".both .lines") == 1).then_some(()));
    ann.click("Hide chat");
    ann.until("a hidden chat", |c| !c.chat_open);
    ann.misses("Message to Lobby");
    write(&mut bob, None, "Anybody there?");
    ann.click("Chat (1 new)");
    ann.until("the chat", |c| c.chat_open);
    ann.sees("Anybody there?");
    ann.click("Hide chat");
    // Moves the buttons.
    ann.misses("Message to Lobby");
    let row = "[...document.querySelectorAll('.person')].find((p) => p.textContent.includes('Bob'))";
    ann.page.ask(&format!("{row}.dispatchEvent(new MouseEvent('dblclick', {{ bubbles: true }}))"));
    ann.sees("Message to Bob");

    // Somebody who has gone cannot be written to; what they wrote stays, with its day.
    let author = ann.state.lock().online().unwrap().member(bob.id).unwrap().author;
    let old = said(author, "long ago");
    ann.state.lock().chat.add(old, Some((author, "Bob")));
    ann.sees("long ago");
    assert!(ann.page.ask("document.querySelector('time').textContent").as_str().unwrap().contains(['1', '2']));
    drop(bob);
    soon("nobody to write to", || (ann.page.ask("document.querySelector('textarea').disabled") == true).then_some(()));
    ann.state.lock().say(Some(author), "still there?".into());
    ann.sees("Bob is not here any more.");

    // Nor is there anything to do about people nobody has heard of, or older messages again.
    for (what, who) in [("open_chat", 999), ("read", 999), ("close_chat", 999)] {
        ann.page.ask(&format!("__TAURI_INTERNALS__.invoke('act', {{ action: {{ {what}: {who} }} }})"));
    }
    ann.state.lock().earlier();
    ann.sees("Message to Lobby");

    // Another channel has a conversation of its own.
    ann.click("Lobby");
    ann.double_click("ACRE");
    ann.click("ACRE");
    ann.misses("Slots are open");
    ann.click("Disconnect");
    ann.sees("Your name");
    assert!(ann.state.lock().chat.people.is_empty());
}

#[test]
fn a_server_without_chat_shows_none() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = run(&runtime, acre_server::Config { chat: false, ..rules() });
    let _bob = join(&runtime, server, "Bob");
    let config =
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() };
    let ann = Robot::new(config);
    ann.state.lock().say(None, "nobody hears this".into());
    ann.click("Connect");
    ann.sees("Bob");
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    assert!(!ann.there("Chat") && !ann.there("Message"));
}

#[test]
fn a_window_opens_where_it_was() {
    let state = State::new(Config::default(), None).shared();
    let mut app =
        App::new("nothing.exe".into(), state.clone(), Network::new(state.clone()).unwrap(), Update::default());
    let place = |x, maximized| gui::Place { x, y: 20, width: 500.0, height: 600.0, maximized, beside: None };
    app.leave(place(10, false));
    app.leave(place(-8, true));
    assert_eq!(state.lock().config.window, Some(place(10, true)), "for when it is made smaller again");
    app.leave(place(30, false));
    assert_eq!(state.lock().config.window, Some(place(30, false)));
    let options = gui::Options { place: Some(place(30, true)), ..window((420.0, 640.0)) };
    let page = Page::open(Box::new(app), options, (420, 640));
    let size = page.window.inner_size().unwrap().to_logical::<f64>(page.window.scale_factor().unwrap());
    assert!((size.width - 500.0).abs() < 2.0, "{size:?}");
    drop(page);
    assert_eq!(state.lock().config.window, Some(place(30, false)), "not where nobody would find it");
}

#[test]
fn the_window_is_wider_with_the_chat() {
    let runtime = Runtime::new().unwrap();
    let (server, stop) = serve(&runtime);
    let state = State::new(
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() },
        None,
    )
    .shared();
    let app = App::new("nothing.exe".into(), state.clone(), Network::new(state.clone()).unwrap(), Update::default());
    let options = gui::Options { smallest: Some((340.0, 420.0)), ..window((420.0, 640.0)) };
    let ann = Robot { page: Page::open(Box::new(app), options, (420, 700)), state, update: Update::default() };
    let window = ann.page.window.clone();
    let scale = window.scale_factor().unwrap();
    let is = |expected: f64| {
        soon(&format!("a width of {expected}"), || {
            let size = window.inner_size().unwrap().to_logical::<f64>(scale);
            ((size.width - expected).abs() < 2.0 && (size.height - 640.0).abs() < 2.0).then_some(())
        });
    };
    let drag = |width: f64| window.set_size(tauri::LogicalSize::new(width, 640.0)).unwrap();
    ann.click("Connect");
    ann.click("Chat");
    ann.sees("Message to Lobby");
    is(900.0);
    ann.click("Hide chat");
    is(420.0);
    // As wide as somebody has made it, but never without use.
    for (dragged, again) in [(1000.0, 1000.0), (500.0, 1000.0)] {
        ann.click("Chat");
        ann.sees("Hide chat");
        soon("more room", || (window.inner_size().unwrap().width as f64 / scale > 800.0).then_some(()));
        drag(dragged);
        is(dragged);
        ann.click("Hide chat");
        is(420.0);
        ann.click("Chat");
        is(again);
        ann.click("Hide chat");
        is(420.0);
    }
    // Smaller than before is how somebody wants it.
    ann.click("Chat");
    is(1000.0);
    drag(400.0);
    is(400.0);
    ann.click("Hide chat");
    ann.misses("Message to Lobby");
    is(400.0);
    drag(420.0);
    is(420.0);

    // At the edge of the screen it moves, and back. Above it, where nobody sees that.
    let area = *window.primary_monitor().unwrap().unwrap().work_area();
    let right = area.position.x + area.size.width as i32;
    let start = right - window.outer_size().unwrap().width as i32 - 10;
    let at = || window.outer_position().unwrap().x;
    window.set_position(tauri::PhysicalPosition::new(start, -30_000)).unwrap();
    ann.click("Chat");
    is(1000.0);
    soon("all of it on the screen", || (at() + window.outer_size().unwrap().width as i32 == right).then_some(()));
    ann.click("Hide chat");
    is(420.0);
    soon("where it was", || (at() == start).then_some(()));

    // It is as wide until somebody disconnects, not only as long as there is a connection.
    ann.click("Chat");
    is(1000.0);
    drop(stop);
    ann.sees("Reconnecting");
    ann.sees("Cancel");
    is(1000.0);
    ann.click("Cancel");
    ann.sees("Your name");
    is(420.0);
    assert!(ann.config().chat_open, "for the next time");
    // Then there is room at once.
    ann.click("Connect");
    is(1000.0);
}

#[test]
fn lines_lead_to_the_channels_inside() {
    let runtime = Runtime::new().unwrap();
    let mut channels =
        named(&[("Lobby", ""), ("Field", ""), ("North", ""), ("Hill", ""), ("South", ""), ("Staff", "")]);
    for (inner, outer) in [(2, "Field"), (3, "North"), (4, "Field")] {
        channels[inner].inside = outer.into();
    }
    let (server, _stop) = run(&runtime, acre_server::Config { channels, ..rules() });
    let config =
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() };
    let ann = Robot::new(config);
    ann.click("Connect");
    ann.sees("Staff");
    let lines = ann.page.ask(
        "[...document.querySelectorAll('.room')].map((r) => [r.ariaLabel, ...[...r.querySelectorAll('.rail')].map(
            (l) => l.className.slice(5) + ' ' + l.style.getPropertyValue('--level'))].join(', '))",
    );
    let expected = [
        "Lobby",
        "Field, start 1",
        "North, through 1, turn 1, start 2",
        "Hill, through 1, turn 2",
        "South, turn 1",
        "Staff",
    ];
    assert_eq!(lines, json!(expected));
}

#[test]
fn people_react_to_messages() {
    let runtime = Runtime::new().unwrap();
    let (server, _stop) = serve(&runtime);
    let mut bob = join(&runtime, server, "Bob");
    let tell = |who: &mut Dummy, what: ToServer| runtime.block_on(who.say(&what)).unwrap();
    let number = |who: &mut Dummy, text: &str| {
        let said = who.wait(|m| match m {
            ToClient::Said(s) if s.text == text => Some(s.number),
            _ => None,
        });
        runtime.block_on(said).unwrap()
    };
    let reacted = |who: &mut Dummy| {
        let reacted = who.wait(|m| match m {
            ToClient::Reacted { author, to, number, emoji, on, .. } => {
                Some((author.name.clone(), *to, *number, *emoji, *on))
            }
            _ => None,
        });
        runtime.block_on(reacted).unwrap()
    };
    tell(&mut bob, ToServer::Modern);
    tell(&mut bob, ToServer::Say { to: None, text: "Radio joke".into(), files: vec![] });
    let joke = number(&mut bob, "Radio joke");
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.click("Chat");
    ann.sees("Radio joke");

    ann.click("React");
    ann.sees("Reactions");
    ann.click("😂");
    ann.misses("Reactions");
    assert_eq!(reacted(&mut bob), ("Ann".into(), None, joke, '😂', true));
    ann.sees("😂 1");
    tell(&mut bob, ToServer::React { to: None, number: joke, emoji: '😂', on: true });
    ann.sees("😂 2");
    ann.hover("😂 2");
    ann.sees("you, Bob");
    // A click takes it back, or joins in.
    ann.click("😂 2");
    ann.sees("😂 1");
    ann.hover("😂 1");
    ann.misses("you, Bob");
    ann.click("😂 1");
    ann.sees("😂 2");
    ann.click("😂 2");
    ann.sees("😂 1");
    tell(&mut bob, ToServer::React { to: None, number: joke, emoji: '😂', on: false });
    ann.misses("😂 1");

    // Everything that closes the choice.
    for close in [
        &(|| ann.escape()) as &dyn Fn(),
        &|| ann.click("Radio joke"),
        &|| _ = ann.page.ask("dispatchEvent(new Event('blur'))"),
        &|| ann.state.lock().join(1, String::new()),
    ] {
        ann.click("React");
        ann.sees("Reactions");
        close();
        ann.misses("Reactions");
    }

    // In private.
    let id = ann.state.lock().online().unwrap().id;
    tell(&mut bob, ToServer::Say { to: Some(id), text: "psst".into(), files: vec![] });
    let secret = number(&mut bob, "psst");
    ann.click("Bob (1 new)");
    ann.sees("psst");
    ann.click("React");
    ann.click("👀");
    let ours = soon("a reaction", || Some(reacted(&mut bob)).filter(|r| r.3 == '👀'));
    assert_eq!(ours, ("Ann".into(), Some(bob.id), secret, '👀', true));
    ann.sees("👀 1");
    tell(&mut bob, ToServer::React { to: Some(id), number: secret, emoji: '🔥', on: true });
    ann.sees("🔥 1");
    // All that can be chosen are taken by the server.
    let all = ann.page.ask("document.querySelector('.tools button').click(), [...document.querySelectorAll('.emojis button')].map((b) => b.textContent)");
    let all: Vec<String> = serde_json::from_value(all).unwrap();
    assert!(
        all.len() == 40
            && all.iter().all(|e| e.chars().count() == 1 && acre_proto::is_emoji(e.chars().next().unwrap())),
        "{all:?}"
    );
}

/// A folder for the server, and one for us.
fn folders(name: &str) -> [PathBuf; 2] {
    let root = std::env::temp_dir().join(format!("crate-window-{name}-{}", std::process::id()));
    clear(&root);
    ["server", "client"].map(|f| {
        std::fs::create_dir_all(root.join(f)).unwrap();
        root.join(f)
    })
}

fn run_in(runtime: &Runtime, config: acre_server::Config, folder: &std::path::Path) -> SocketAddr {
    let _guard = runtime.enter();
    let server = Server::bind(config, &Identity::generate().unwrap()).unwrap();
    server.keep_in(folder).unwrap();
    server.trust_nearby_links();
    let address = server.local_addr().unwrap();
    runtime.spawn(server.serve(std::future::pending()));
    address
}

fn changed(runtime: &Runtime, who: &mut Dummy) -> (u64, Change) {
    let changed = who.wait(|m| match m {
        ToClient::Changed { number, change, .. } => Some((*number, change.clone())),
        _ => None,
    });
    runtime.block_on(changed).unwrap()
}

#[test]
fn messages_are_edited_and_deleted() {
    let runtime = Runtime::new().unwrap();
    let config = acre_server::Config { admin_password: "boss".into(), ..rules() };
    let (server, _stop) = run(&runtime, config);
    let tell = |who: &mut Dummy, what: ToServer| runtime.block_on(who.say(&what)).unwrap();
    let say = |to, text: &str| ToServer::Say { to, text: text.into(), files: vec![] };
    let mut bob = join(&runtime, server, "Bob");
    tell(&mut bob, ToServer::Modern);
    // More than come at once.
    for n in 0..7 {
        let mut other = join(&runtime, server, &format!("W{n}"));
        tell(&mut other, ToServer::Modern);
        for m in 0..8 {
            tell(&mut other, say(None, &format!("Line {n}{m}")));
        }
        soon("all of it", || (written(&runtime, &mut other).1 == format!("Line {n}7")).then_some(()));
    }
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.click("Chat");
    ann.sees("Line 67");
    assert!(!ann.there("Line 00"));
    ann.page.ask("document.querySelector('.lines').scrollTop = -1e6");
    ann.sees("Line 00");
    assert!(!ann.there("Earlier messages"));
    ann.page.ask("document.querySelector('.lines').scrollTop = 0");

    // Up brings back the last one.
    ann.click("Message to Lobby");
    ann.write("On my wai");
    ann.enter();
    let mut last = || soon("a message", || Some(written(&runtime, &mut bob)).filter(|w| w.1 == "On my wai"));
    last();
    ann.sees("On my wai");
    let up = |ann: &Robot| {
        ann.click("Message to Lobby");
        ann.key("ArrowUp", 38);
        ann.sees("Edit message");
    };
    let all = "document.activeElement.select()";
    up(&ann);
    ann.page.ask(all);
    ann.write("nonsense");
    ann.escape();
    ann.misses("Edit message");
    up(&ann);
    ann.page.ask(all);
    ann.write("On my way");
    ann.enter();
    let (number, change) = changed(&runtime, &mut bob);
    assert_eq!(change, Change::Text("On my way".into()));
    ann.sees("On my way");
    ann.sees("(edited)");
    ann.misses("Edit message");
    ann.click("Edit");
    ann.sees("Edit message");
    ann.click("Message to Lobby");
    ann.misses("Edit message");

    // Only what is one's own, at first.
    let bins = || ann.page.ask("document.querySelectorAll('[aria-label=\"Delete…\"]').length");
    assert_eq!(bins(), json!(1));
    let choices = || ann.page.ask("document.querySelectorAll('.choice').length");
    ann.click("Delete…");
    ann.sees("Delete?");
    assert_eq!(choices(), json!(0));
    ann.click("Cancel");
    ann.misses("Delete?");
    ann.click("Delete…");
    ann.click("Delete");
    assert!(matches!(changed(&runtime, &mut bob), (n, Change::Deleted(_)) if n == number));
    ann.sees("Message deleted");
    assert_eq!(bins(), json!(0));

    // And then all of it.
    tell(&mut bob, say(None, "Buy gold"));
    ann.sees("Buy gold");
    ann.state.lock().become_admin("boss".into());
    ann.sees("Your role is now Administrator.");
    ann.click("OK");
    ann.misses("Your role is now");
    let delete = |what: &str| {
        ann.page.ask("[...document.querySelectorAll('[aria-label=\"Delete…\"]')].at(-1).click()");
        ann.click(what);
        ann.click("Delete");
        ann.misses("Delete?");
    };
    delete("This message");
    ann.misses("Buy gold");
    tell(&mut bob, ToServer::Admin("boss".into()));
    let theirs = ann.state.lock().chat.channel.lines.back().unwrap().number;
    tell(&mut bob, say(None, "Buy silver"));
    ann.sees("Buy silver");
    delete("Everything by Bob in this channel");
    ann.misses("Buy silver");
    soon("all of it to go", || ann.state.lock().chat.channel.find(theirs).is_none().then_some(()));
    ann.sees("Line 67");
    // Somebody else can, too.
    let mine = ann.state.lock().chat.channel.lines.back().unwrap().number;
    tell(&mut bob, ToServer::Change { to: None, number: mine - 1, text: None });
    let line = ann.state.lock().chat.channel.lines.iter().rev().find(|l| l.text == "Line 67").unwrap().number;
    tell(&mut bob, ToServer::Change { to: None, number: line, text: None });
    ann.sees("Message deleted by Bob");
    delete("Everything in this channel");
    ann.misses("Line 65");
    soon("nothing", || ann.state.lock().chat.channel.lines.is_empty().then_some(()));

    // Between two, there is what was said, and what one keeps of it.
    let id = ann.state.lock().online().unwrap().id;
    tell(&mut bob, say(Some(id), "between us"));
    ann.click("Bob (1 new)");
    ann.sees("Message to Bob");
    ann.misses("new)");
    ann.write("sure");
    ann.enter();
    ann.sees("sure");
    delete("This message");
    ann.sees("Message deleted");
    ann.page.ask("document.querySelector('[aria-label=\"Delete…\"]').click()");
    ann.sees("The whole conversation, on this PC only");
    ann.click("Delete");
    ann.sees("Message to Lobby");
    assert!(ann.state.lock().chat.people.is_empty());
}

#[test]
fn private_messages_are_there_the_next_day() {
    let runtime = Runtime::new().unwrap();
    let [server_folder, folder] = folders("private");
    let server = run_in(&runtime, rules(), &server_folder);
    let tell = |who: &mut Dummy, what: ToServer| runtime.block_on(who.say(&what)).unwrap();
    let mut bob = join(&runtime, server, "Bob");
    tell(&mut bob, ToServer::Modern);
    let config =
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() };
    for day in 0..2 {
        let state = State::new(config.clone(), Some(folder.join("config.toml"))).shared();
        let network = Network::new(state.clone()).unwrap();
        let app = App::new("nothing.exe".into(), state.clone(), network, Update::default());
        let page = Page::open(Box::new(app), window((420.0, 640.0)), (420, 700));
        let ann = Robot { page, state, update: Update::default() };
        ann.click("Connect");
        ann.sees("Bob");
        let id = ann.state.lock().online().unwrap().id;
        ann.click("Chat");
        if day == 0 {
            tell(&mut bob, ToServer::Say { to: Some(id), text: "psst".into(), files: vec![] });
            ann.click("Bob (1 new)");
            ann.sees("psst");
            ann.misses("new)");
            ann.click("Close Bob");
            ann.misses("Close Bob");
            ann.click("Chat");
            ann.misses("Message to Lobby");
        } else {
            // Among the channels again.
            ann.click("Chat");
            ann.misses("Message to Lobby");
            assert!(!ann.there("Close Bob"));
        }
        ann.right_click("Bob");
        ann.click("Message");
        ann.sees("psst");
        ann.click("Disconnect");
        ann.sees("Your name");
    }
    clear(folder.parent().unwrap());
}

#[test]
fn roles_have_colours_and_can_be_given() {
    let runtime = Runtime::new().unwrap();
    let role = |name: &str, color: &str| acre_server::RoleConfig {
        name: name.into(),
        color: color.into(),
        reactions: Some(name != "Guest"),
        voice_activation: Some(name == "Zeus"),
        file_size_mb: Some(0),
        ..Default::default()
    };
    let zeus =
        acre_server::RoleConfig { password: "olympus".into(), kick: true, give_roles: true, ..role("Zeus", "#e0a030") };
    let roles = vec![role("Founder", "#ffffff"), zeus, role("Guest", "#00ff00")];
    let (server, _stop) = run(&runtime, acre_server::Config { roles, ..rules() });
    let mut bob = join(&runtime, server, "Bob");
    runtime.block_on(bob.say(&ToServer::Modern)).unwrap();
    runtime.block_on(bob.say(&ToServer::Say { to: None, text: "Hi".into(), files: vec![] })).unwrap();
    let ann = Robot::new(Config {
        name: "Ann".into(),
        server: server.to_string(),
        password: "sesame".into(),
        ..Config::default()
    });
    ann.click("Connect");
    ann.sees("Bob");
    ann.right_click("Bob");
    ann.sees("Volume of Bob");
    assert!(!ann.there("Role of Bob"));
    ann.escape();
    ann.state.lock().become_admin("olympus".into());
    ann.sees("Your role is now Zeus.");
    ann.click("OK");
    ann.misses("Your role is now");
    let color = |who: &str| {
        let row = format!("[...document.querySelectorAll('.person')].find((p) => p.textContent.includes('{who}'))");
        ann.page.ask(&format!("{row}.querySelector('.colored')?.style.getPropertyValue('--role') ?? ''"))
    };
    soon("our colour", || (color("Ann") == "#e0a030").then_some(()));
    assert_eq!(color("Bob"), "");
    // Neither the one above, nor what may not be done.
    ann.right_click("Bob");
    ann.sees("Role of Bob");
    assert!(ann.there("Kick…") && !ann.there("Ban…"));
    let names = "[...document.querySelectorAll('.menu option')].map((o) => o.textContent)";
    assert_eq!(ann.page.ask(names), json!(["Zeus", "Guest", "None"]));
    ann.choose("Role of Bob", "Guest");
    soon("their colour", || (color("Bob") == "#00ff00").then_some(()));
    ann.escape();
    ann.click("Chat");
    ann.sees("Hi");
    assert!(!ann.there("Send files"));

    // Bright ones are readable, too.
    for (theme, light) in [("light", true), ("dark", false)] {
        ann.page.ask(&format!("document.documentElement.style.colorScheme = '{theme}'"));
        let shown = ann.page.ask(
            "(() => { const d = document.createElement('i'); d.className = 'colored'; \
             d.style.setProperty('--role', '#ffffff'); document.body.append(d); \
             const c = getComputedStyle(d).color; d.remove(); return c; })()",
        );
        let shown = shown.as_str().unwrap();
        let bright: f64 = shown.trim_start_matches("oklch(").split(' ').next().unwrap().parse().unwrap();
        assert!(if light { bright <= 0.51 } else { bright >= 0.73 }, "{theme}: {shown}");
    }

    // To be nobody special again.
    ann.click("Chat");
    ann.misses("Message to Lobby");
    let id = ann.state.lock().online().unwrap().id;
    ann.state.lock().give_role(id, 3);
    ann.sees("You have no role any more.");
    soon("no colour", || (color("Ann") == "").then_some(()));

    // Nor is anything left of it, or of what was open, after leaving.
    ann.state.lock().become_admin("olympus".into());
    soon("our colour again", || (color("Ann") == "#e0a030").then_some(()));
    let parts =
        || ann.page.ask("[...document.body.children].map((e) => e.localName + '.' + e.className.split(' ')[0])");
    ann.right_click("Bob");
    ann.click("Kick…");
    ann.sees("Kick Bob?");
    // As when the connection breaks: the question is in front of everything.
    ann.page.ask("__TAURI_INTERNALS__.invoke('act', { action: 'disconnect' }); 0");
    ann.sees("Your name");
    soon("nothing but the start", || (parts() == json!(["div.all", "main.", "footer."])).then_some(()));
}

/// A picture that can really be shown.
fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..width * height).flat_map(|i| [(i % 251) as u8, 120, 60]).collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    data
}

#[test]
fn files_and_pictures() {
    use acre_client::gui::Stage;
    static REVEALED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    static VISITED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static CHOSEN: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let runtime = Runtime::new().unwrap();
    let [server_folder, folder] = folders("files");
    let server = run_in(&runtime, acre_server::Config { file_size_mb: 2, ..rules() }, &server_folder);
    let mut bob = join(&runtime, server, "Bob");
    let tell = |who: &mut Dummy, what: ToServer| runtime.block_on(who.say(&what)).unwrap();
    tell(&mut bob, ToServer::Modern);
    let config =
        Config { name: "Ann".into(), server: server.to_string(), password: "sesame".into(), ..Config::default() };
    let state = State::new(config, None).shared();
    let app = || {
        let network = Network::new(state.clone()).unwrap();
        let mut app = App::new("nothing.exe".into(), state.clone(), network, Update::default());
        app.choose_files = || CHOSEN.lock().unwrap().clone();
        app.browse = |address| VISITED.lock().unwrap().push(address.to_owned());
        app.reveal = |path| REVEALED.lock().unwrap().push(path.into());
        app.downloads = folder.clone();
        app
    };
    let mut second = app();
    let page = Page::open(Box::new(app()), window((420.0, 640.0)), (420, 700));
    let ann = Robot { page, state: state.clone(), update: Update::default() };
    ann.click("Connect");
    ann.click("Chat");
    ann.sees("Message to Lobby");

    // Nothing to edit yet.
    ann.click("Message to Lobby");
    ann.key("ArrowUp", 38);

    // Chosen, and what cannot be sent.
    let plan: Vec<u8> = (0..1_500_000u32).map(|n| (n % 253) as u8).collect();
    let [good, large, empty] = ["plan.txt", "large.zip", "empty.txt"].map(|n| folder.join(n));
    std::fs::write(&good, &plan).unwrap();
    std::fs::write(&large, vec![0; (2 << 20) + 1]).unwrap();
    std::fs::write(&empty, "").unwrap();
    for (path, problem) in [
        (large, "\"large.zip\" is larger than the 2 MB you can send on this server."),
        (empty, "\"empty.txt\" is empty."),
        (folder.clone(), "\"client\" is a folder."),
        (folder.join("no"), "\"no\" cannot be read."),
    ] {
        *CHOSEN.lock().unwrap() = vec![path];
        ann.click("Send files");
        ann.sees(problem);
    }
    ann.click("OK");
    *CHOSEN.lock().unwrap() = vec![good.clone()];
    ann.click("Send files");
    ann.sees("plan.txt");
    ann.click("Remove plan.txt");
    ann.misses("plan.txt");
    // Dropped on the window, and from the clipboard.
    second.dropped(vec![good]);
    ann.sees("plan.txt");
    let map = picture(640, 320);
    let bytes = serde_json::to_string(&map).unwrap();
    ann.page.ask(&format!(
        "(() => {{ const d = new DataTransfer(); d.items.add(new File([new Uint8Array({bytes})], 'map.png', {{ type: 'image/png' }})); \
         document.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: d, bubbles: true, cancelable: true }})); }})()"
    ));
    ann.sees("map.png");
    soon("both", || (state.lock().transfers.uploads.iter().filter(|u| u.file.is_some()).count() == 2).then_some(()));
    let waiting = "document.querySelector('[type=submit]').disabled";
    soon("a way to send them", || (ann.page.ask(waiting) == false).then_some(()));
    ann.click("Message to Lobby");
    ann.write("Look");
    ann.enter();
    let files = bob.wait(|m| if let ToClient::Said(s) = m { Some(s.files.clone()) } else { None });
    let files = runtime.block_on(files).unwrap();
    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["plan.txt", "map.png"]);
    assert_eq!(runtime.block_on(bob.get(files[0].id)).unwrap(), plan);
    ann.misses("Remove plan.txt");

    // Shown, and saved without taking the place of anything.
    let shown = |of: &str| ann.page.ask(&format!("document.querySelector('{of}')?.naturalWidth ?? 0"));
    soon("the picture", || (shown(".picture img") == 640).then_some(()));
    ann.click("Save");
    ann.sees("Show in folder");
    ann.click("Show in folder");
    soon("the folder", || (*REVEALED.lock().unwrap() == [folder.join("plan (2).txt")]).then_some(()));
    assert_eq!(std::fs::read(folder.join("plan (2).txt")).unwrap(), plan);
    let mark = std::fs::read_to_string(folder.join("plan (2).txt:Zone.Identifier")).unwrap();
    assert!(mark.contains("ZoneId=3"), "Windows asks before it starts it");
    ann.click("Picture: map.png");
    soon("the large one", || (shown("dialog img") == 640).then_some(()));
    ann.click("Close");
    ann.misses("Close");
    // A click on it closes it as well.
    ann.click("Picture: map.png");
    ann.sees("Close");
    ann.page.ask("document.querySelector('dialog img').click()");
    ann.misses("Close");

    // From others: by a link, and one that is gone.
    let web = acre_dummy::site([("/far.png".to_owned(), picture(20, 10))].into());
    tell(&mut bob, ToServer::Say { to: None, text: format!("{web}/far.png"), files: vec![] });
    ann.click("Picture: far.png");
    // Until then the buttons below it move.
    soon("the large one", || (shown("dialog img") == 20).then_some(()));
    ann.click("Open link");
    soon("the browser", || (*VISITED.lock().unwrap() == [format!("{web}/far.png")]).then_some(()));
    ann.click("Close");
    ann.misses("Open link");
    let file = runtime.block_on(bob.put("late.png", &map)).unwrap();
    tell(&mut bob, ToServer::Say { to: None, text: "Late".into(), files: vec![file.id] });
    ann.click("Picture: late.png");
    ann.sees("Close");
    // It closes with its message.
    let late = state.lock().chat.channel.lines.iter().find(|l| l.text == "Late").unwrap().number;
    tell(&mut bob, ToServer::Change { to: None, number: late, text: None });
    ann.misses("Close");
    // Begins like a picture, but is none.
    let web = acre_dummy::site([("/odd.png".to_owned(), [&map[..24], &[9; 40]].concat())].into());
    tell(&mut bob, ToServer::Say { to: None, text: format!("Odd: {web}/odd.png"), files: vec![] });
    let odd = || state.lock().chat.channel.lines.iter().any(|l| l.text.starts_with("Odd") && !l.files.is_empty());
    soon("what the server found", || odd().then_some(()));
    ann.sees("Odd: ");
    ann.misses("Picture: odd.png");

    // Text from the clipboard is just that. Files need none to go with them, but can get one.
    ann.page.ask("document.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste', { clipboardData: new DataTransfer() }))");
    ann.page.ask("document.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste'))");
    let small = folder.join("small.txt");
    std::fs::write(&small, "x").unwrap();
    second.dropped(vec![small]);
    ann.sees("Remove small.txt");
    soon("a way to send it", || (ann.page.ask(waiting) == false).then_some(()));
    ann.click("Message to Lobby");
    ann.enter();
    ann.misses("Remove small.txt");
    ann.sees("small.txt");
    let edit = |ann: &Robot| {
        ann.click("Message to Lobby");
        ann.key("ArrowUp", 38);
        ann.sees("Edit message");
    };
    edit(&ann);
    ann.enter();
    ann.misses("Edit message");
    edit(&ann);
    ann.write("So small");
    ann.enter();
    ann.sees("So small");
    ann.sees("(edited)");
    // Without its text there is still the file.
    edit(&ann);
    ann.page.ask("document.activeElement.select()");
    ann.key("Backspace", 8);
    ann.enter();
    ann.misses("So small");
    assert!(ann.there("small.txt") && ann.there("(edited)"));

    // What cannot go along says why, and what is not there yet is waited for.
    second.dropped(vec![folder.join("small.txt")]);
    ann.sees("Remove small.txt");
    soon("it to be there", || state.lock().transfers.uploads[0].file.take());
    soon("the wait", || (ann.page.ask(waiting) == true).then_some(()));
    ann.click("Message to Lobby");
    ann.write("Wait");
    ann.enter();
    assert_eq!(ann.page.ask("document.querySelector('.write textarea').value"), "Wait");
    state.lock().transfers.uploads[0].error = Some("No room for it.".into());
    ann.sees("No room for it.");
    ann.click("Remove small.txt");
    ann.misses("No room for it.");

    // One that the server does not have.
    let author = state.lock().online().unwrap().member(bob.id).unwrap().author;
    let huge = File { id: 77, name: "huge.iso".into(), size: 5 << 30, picture: None, link: None };
    state.lock().chat.add(Said { number: 900, files: vec![huge], ..said(author, "Mods") }, None);
    ann.sees("5.0 GB");
    let more = File { id: 78, name: "more.zip".into(), size: 20 << 20, picture: None, link: None };
    state.lock().chat.add(Said { number: 901, files: vec![more], ..said(author, "More") }, None);
    ann.sees("20 MB");
    ann.page.ask("document.querySelector('[aria-label=\"huge.iso\"] [aria-label=Save]').click()");
    soon("a failure", || state.lock().transfers.downloads.get(&77)?.error.clone());
    ann.misses("5.0 GB");
    // Asking for older ones where there are none does no harm.
    state.lock().chat.channel.more = true;
    ann.click("Earlier messages");
    ann.misses("Earlier messages");
    clear(&server_folder);
    let file = runtime.block_on(bob.put("x", b"x"));
    assert!(file.is_err());
    ann.page.ask("__TAURI_INTERNALS__.invoke('act', { action: { save: { to: null, number: 5, id: '1' } } })");
    let refused = ann.page.ask("fetch('http://picture.localhost/x').then((r) => r.status, () => 'refused')");
    assert_eq!(refused, "refused", "the page can only show them");
    clear(folder.parent().unwrap());
}
