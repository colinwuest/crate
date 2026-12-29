//! Two whole clients and a server on this machine, with a stand-in for Arma.
//!
//! Set ACRE_ARMA_DLL to the mod's ACRE2Arma_x64.dll to have one player's game
//! speak through the real extension (uses the real pipe names, so nothing else
//! may be serving them, unless ACRE_PIPES names a 14-letter stem that replaces
//! "acre_comm_pipe" in a copy of the DLL).
#![cfg(windows)]

use acre_client::codec::{self, Decoder, Encoder, PACKET};
use acre_client::config::Config;
use acre_client::country::Shown;
use acre_client::microphone::Microphone;
use acre_client::net::{Network, IDENTITY_CHANGED};
use acre_client::pipe;
use acre_client::state::{Shared, State};
use acre_core::FRAME;
use acre_dummy::{endpoint_at, Dummy};
use acre_proto::{Country, Grade, ToServer, Voice};
use acre_server::{ChannelConfig, Identity, Server};
use std::ffi::{c_char, c_int, CStr, CString};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Extension = unsafe extern "system" fn(*mut c_char, c_int, *const c_char);

/// The game's end of the conversation.
enum Game {
    Real(libloading::Library),
    StandIn { to: std::fs::File, received: Receiver<String> },
}

impl Game {
    fn real(path: &str) -> Self {
        let g = Self::Real(unsafe { libloading::Library::new(path) }.expect("load ACRE2Arma"));
        println!("open: {:?}", g.call("0"));
        g
    }

    fn stand_in(names: &pipe::Names) -> Self {
        let open = |n: &str| wait_for("pipe", || std::fs::File::options().read(true).write(true).open(n).ok());
        let mut from = open(&names.from_us);
        let to = open(&names.to_us);
        let (tx, received) = channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n) = from.read(&mut b) {
                let text = String::from_utf8_lossy(&b[..n]).trim_end_matches('\0').to_owned();
                if n == 0 || tx.send(text).is_err() {
                    return;
                }
            }
        });
        Self::StandIn { to, received }
    }

    fn call(&self, command: &str) -> String {
        let Self::Real(lib) = self else { unreachable!() };
        let command = CString::new(command).unwrap();
        let mut out = vec![0u8; 4096];
        unsafe {
            let f = lib.get::<Extension>(b"RVExtension").unwrap();
            f(out.as_mut_ptr().cast(), 4096, command.as_ptr());
        }
        CStr::from_bytes_until_nul(&out).unwrap().to_string_lossy().into_owned()
    }

    fn send(&mut self, message: &str) {
        match self {
            Self::Real(_) => {
                self.call(&format!("2{message}"));
            }
            Self::StandIn { to, .. } => to.write_all(message.as_bytes()).unwrap(),
        }
    }

    fn poll(&mut self) -> Option<String> {
        match self {
            Self::Real(_) => Some(self.call("3")).filter(|s| !s.is_empty() && !s.starts_with('_')),
            Self::StandIn { received, .. } => received.try_recv().ok(),
        }
    }

    /// Waits for a message with this beginning, skipping others.
    fn expect(&mut self, start: &str) -> String {
        wait_for(start, || self.poll().filter(|m| m.starts_with(start)))
    }

    /// What the mod does at the start of a mission when the line was cut since the last one.
    fn again(self, names: &pipe::Names) -> Self {
        let Self::Real(_) = &self else { return Self::stand_in(names) };
        self.call("0");
        wait_for("the end of the old line", || (self.call("3") == "_JERR_FALSE").then_some(()));
        self.call("1");
        wait_for("a new line", || (self.call("0") == "1").then_some(()));
        self
    }

    fn quit(self) {
        if let Self::Real(_) = self {
            self.call("1");
        }
    }
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(start.elapsed() < Duration::from_secs(8), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct Player {
    state: Shared,
    network: Network,
    microphone: Microphone,
    clock: usize,
}

impl Player {
    fn new(name: &str, server: SocketAddr, names: &pipe::Names) -> Self {
        let config = Config {
            name: name.into(),
            server: server.to_string(),
            password: "sesame".into(),
            // The test signal is a tone, which noise suppression rightly removes.
            noise_suppression: false,
            automatic_gain: false,
            ..Config::default()
        };
        let state = State::new(config, None).shared();
        pipe::start(state.clone(), names.clone(), Arc::new(AtomicBool::new(false)));
        let mut network = Network::new(state.clone()).unwrap();
        network.connect();
        wait_for("connection", || state.lock().online().map(|_| ()));
        Self { microphone: Microphone::new(state.clone()).unwrap(), state, network, clock: 0 }
    }

    fn id(&self) -> u16 {
        self.state.lock().online().unwrap().id
    }

    fn channel(&self) -> u16 {
        self.state.lock().online().unwrap().my_channel()
    }

    fn hold_talk_key(&self, down: bool) {
        self.state.lock().talk_key_down = down;
    }

    fn hum(&mut self) {
        let samples: Vec<f32> = (0..FRAME).map(|i| ((self.clock * FRAME + i) as f32 * 0.04).sin() * 0.5).collect();
        self.clock += 1;
        self.microphone.push(&samples);
    }
}

/// Lets 10 ms pieces of real time pass; `speaker` hums, `listener` hears.
/// Returns the listener's (left, right) loudness over the second half.
fn listen(speaker: &mut Player, listener: &Player, frames: usize) -> (f64, f64) {
    let start = Instant::now();
    let (mut left, mut right) = (0.0, 0.0);
    for n in 0..frames {
        speaker.hum();
        listener.state.lock().tick();
        let mut out = [0i16; FRAME * 2];
        listener.state.lock().render(&mut out, 2);
        if n >= frames / 2 {
            for f in out.chunks(2) {
                left += (f[0] as f64).powi(2);
                right += (f[1] as f64).powi(2);
            }
        }
        std::thread::sleep(
            (start + Duration::from_millis(10 * (n as u64 + 1))).saturating_duration_since(Instant::now()),
        );
    }
    let count = ((frames - frames / 2) * FRAME) as f64;
    ((left / count).sqrt(), (right / count).sqrt())
}

struct Running {
    address: SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    fn stop(self, runtime: &tokio::runtime::Runtime) {
        self.stop.send(()).unwrap();
        runtime.block_on(self.task).unwrap();
    }
}

/// `None` while the port is still being released.
/// Where servers remember people from one to the next.
fn server_folder() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("crate-e2e-{}", std::process::id()))
}

fn serve(runtime: &tokio::runtime::Runtime, listen: SocketAddr, identity: &Identity) -> Option<Running> {
    let channel = |n: &str, p: &str| ChannelConfig { name: n.into(), password: p.into(), ..Default::default() };
    let config = acre_server::Config {
        listen,
        password: "sesame".into(),
        voice_kbps: 48,
        admin_password: "boss".into(),
        channels: vec![channel("Lobby", ""), channel("ACRE", ""), channel("ACRE Test Range", "range")],
        ..Default::default()
    };
    let _guard = runtime.enter();
    let server = Server::bind(config, identity).ok()?;
    server.keep_in(&server_folder()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let address = server.local_addr().unwrap();
    Some(Running { address, stop, task: runtime.spawn(server.serve(async { stopped.await.unwrap_or(()) })) })
}

#[test]
fn a_session() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let identity = Identity::generate().unwrap();
    std::fs::create_dir_all(server_folder()).unwrap();
    let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &identity).unwrap();
    let address = server.address;

    // Several test runs may be going on at once.
    let run = std::process::id();
    let named = |n: &str| pipe::Names {
        from_us: format!(r"\\.\pipe\acre_e2e_{run}_{n}_from"),
        to_us: format!(r"\\.\pipe\acre_e2e_{run}_{n}_to"),
        logs: None,
    };
    let dll = std::env::var("ACRE_ARMA_DLL").ok();
    let alice_pipes = if dll.is_some() {
        let stem = std::env::var("ACRE_PIPES").unwrap_or("acre_comm_pipe".into());
        pipe::Names { from_us: format!(r"\\.\pipe\{stem}_fromTS"), to_us: format!(r"\\.\pipe\{stem}_toTS"), logs: None }
    } else {
        named("alice")
    };
    // Arma's log tells which of the newer mods Bob has.
    let logs = std::env::temp_dir().join(format!("crate-e2e-logs-{run}"));
    std::fs::create_dir_all(&logs).unwrap();
    let line = r"CallExtension loaded: ACRE2Arma (D:\@acre2\ACRE2Arma_x64.dll) [2.14.0.1064]";
    std::fs::write(logs.join("arma3_x64_today.rpt"), line).unwrap();
    let bob_pipes = pipe::Names { logs: Some(logs.clone()), ..named("bob") };
    let alice = Player::new("Alice", address, &alice_pipes);
    let mut bob = Player::new("Bob", address, &bob_pipes);
    let (a, b) = (alice.id(), bob.id());
    if dll.is_some() {
        wait_for("our pipes", || (!alice.state.lock().problems.contains_key("game")).then_some(()));
        std::thread::sleep(Duration::from_millis(200));
    }

    wait_for("the server's bitrate", || (alice.state.lock().voice_bitrate == 48_000).then_some(()));

    // Outside the game it is an ordinary voice chat.
    bob.hold_talk_key(true);
    let (l, r) = listen(&mut bob, &alice, 60);
    assert!(l > 3000.0 && (l - r).abs() < 1.0, "plain voice: {l} {r}");
    bob.hold_talk_key(false);
    listen(&mut bob, &alice, 20);

    // Flags: chosen, changed and taken down again, for those here and those to come.
    let flag = |of: &Player, by: &Player| by.state.lock().online().unwrap().person(of.id()).and_then(|p| p.country);
    let show = |p: &Player, what: Shown| p.state.lock().config.country = what;
    show(&alice, Shown::Chosen("SE".into()));
    let ticking = |what: &str, done: &dyn Fn() -> bool| {
        wait_for(what, || {
            alice.state.lock().tick();
            bob.state.lock().tick();
            done().then_some(())
        })
    };
    ticking("flag", &|| flag(&alice, &bob) == Country::new("SE"));
    let late = Player::new("Late", address, &named("late"));
    wait_for("flag for the latecomer", || (flag(&alice, &late) == Country::new("SE")).then_some(()));
    show(&alice, Shown::Nothing);
    ticking("no flag", &|| flag(&alice, &bob).is_none() && flag(&alice, &late).is_none());
    drop(late);

    // Both start the game.
    let start_alice = || match &dll {
        Some(path) => Game::real(path),
        None => Game::stand_in(&alice_pipes),
    };
    let mut alice_game = start_alice();
    let mut bob_game = Game::stand_in(&bob_pipes);
    if dll.is_some() {
        println!("through the real extension");
    }
    // Off they go to the ACRE channel, even though the game's own option is off.
    alice_game.send("setSetting:disableTS3ChannelSwitch,0,");
    wait_for("ACRE channel", || (alice.channel() == 1 && bob.channel() == 1).then_some(()));
    // One plays with the old mod, the other with a new one.
    alice_game.send("getPluginVersion:,");
    alice_game.send("setVoiceCurveModel:0,1,");
    assert_eq!(alice_game.expect("handleGetPluginVersion"), "handleGetPluginVersion:2.9.0.1042");
    for m in
        ["getPluginVersion:,", "getVOIPChannelName:", "getVOIPChannelUID:", "getVOIPServerName:", "getVOIPServerUID:"]
    {
        bob_game.send(m);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(bob_game.expect("handleGetPluginVersion"), "handleGetPluginVersion:2.14.0.1064");
    std::fs::remove_dir_all(&logs).unwrap();
    assert_eq!(bob_game.expect("handleGetVOIPChannelName"), "handleGetVOIPChannelName:ACRE");
    assert!(bob_game.expect("handleGetVOIPServerName").len() > "handleGetVOIPServerName:".len());
    assert!(bob_game.expect("handleGetVOIPServerUID").len() > 40);
    alice_game.send("ping:");
    alice_game.expect("pong:");
    for g in [&mut alice_game, &mut bob_game] {
        g.send("setTs3ChannelDetails:,range,Test Range,");
    }
    wait_for("mission channel", || (alice.channel() == 2 && bob.channel() == 2).then_some(()));
    alice_game.send("getClientID:2:11,765,");
    assert_eq!(alice_game.expect("handleGetClientID"), format!("handleGetClientID:{a},2:11,"));
    assert_eq!(bob_game.expect("handleGetClientID"), format!("handleGetClientID:{a},2:11,"));
    bob_game.send("getClientID:2:22,766,");
    assert_eq!(alice_game.expect("handleGetClientID"), format!("handleGetClientID:{b},2:22,"));

    // Bob talks. Alice hears nothing until her game says where he stands.
    bob.hold_talk_key(true);
    let (l, r) = listen(&mut bob, &alice, 40);
    assert_eq!((l, r), (0.0, 0.0), "not placed yet");
    assert_eq!(alice_game.expect("remoteStartSpeaking"), format!("remoteStartSpeaking:{b},0,2:22,0,,"));
    bob_game.expect(&format!("localStartSpeaking:{b},0,0,,"));
    alice_game.send("updateSelf:0,0,0,0,1,0,0,");
    alice_game.send(&format!("updateSpeakingData:d,{b},0,1,3,0,0,-1,0,0,"));
    let (l, r) = listen(&mut bob, &alice, 60);
    println!("three metres to the right: left {l:.0}, right {r:.0}");
    assert!(r > 100.0 && r > 1.5 * l, "{l} {r}");
    alice_game.send(&format!("updateSpeakingData:d,{b},0,1,-3,0,0,1,0,0,"));
    let (l, r) = listen(&mut bob, &alice, 60);
    println!("three metres to the left: left {l:.0}, right {r:.0}");
    assert!(l > 100.0 && l > 1.5 * r, "{l} {r}");

    // He switches to the radio, which plays in her right ear.
    bob.hold_talk_key(false);
    bob_game.send("startRadioSpeaking:ACRE_PRC343_ID_1");
    listen(&mut bob, &alice, 15);
    alice_game.expect(&format!("remoteStopSpeaking:{b},2:22,0,,"));
    alice_game.expect(&format!("remoteStartSpeaking:{b},0,2:22,1,ACRE_PRC343_ID_1,"));
    alice_game.send(&format!("updateSpeakingData:r,{b},0,1,1,1,0,0,2,0,0,"));
    let (l, r) = listen(&mut bob, &alice, 60);
    println!("radio in the right ear: left {l:.0}, right {r:.0}");
    assert!(r > 500.0 && l < 0.05 * r, "{l} {r}");
    bob_game.send("stopRadioSpeaking:,");
    listen(&mut bob, &alice, 40);
    alice_game.expect(&format!("remoteStopSpeaking:{b},2:22,1,ACRE_PRC343_ID_1,"));
    assert_eq!(listen(&mut bob, &alice, 20), (0.0, 0.0));

    // Bob dies and cannot talk.
    bob_game.send("localMute:1");
    wait_for("silence", || bob.state.lock().engine.is_silenced().then_some(()));
    bob.hold_talk_key(true);
    listen(&mut bob, &alice, 20);
    assert!(!bob.state.lock().transmitting);
    bob.hold_talk_key(false);
    bob_game.send("localMute:0");

    // The server restarts; everyone finds their way back to the mission.
    let admin = |p: &Player| p.state.lock().online().is_some_and(|o| o.rights().ban).then_some(());
    alice.state.lock().become_admin("boss".into());
    wait_for("the administrator", || admin(&alice));
    server.stop(&runtime);
    wait_for("loss of connection", || {
        (alice.state.lock().online().is_none() && bob.state.lock().online().is_none()).then_some(())
    });
    let server = wait_for("port", || serve(&runtime, address, &identity));
    let there = |p: &Player| p.state.lock().online().is_some_and(|o| o.my_channel() == 2);
    wait_for("return to the mission", || {
        alice_game.send("ping:");
        bob_game.send("ping:");
        std::thread::sleep(Duration::from_millis(50));
        (there(&alice) && there(&bob)).then_some(())
    });

    wait_for("the administrator again", || admin(&alice));

    // The mission is over. The games just fall silent, and while people choose their slots
    // for the next one, everybody hears everybody.
    wait_for("the end of the mission", || (alice.channel() == 0 && bob.channel() == 0).then_some(()));
    bob.hold_talk_key(true);
    let (l, r) = listen(&mut bob, &alice, 60);
    assert!(l > 3000.0 && (l - r).abs() < 1.0, "slotting: {l} {r}");
    // Also during the briefing, until the mission starts.
    let mut alice_game = alice_game.again(&alice_pipes);
    alice_game.send("setSoundSystemMasterOverride:1,");
    alice_game.send("ping:");
    alice_game.expect("pong:");
    wait_for("both in one channel", || {
        bob.state.lock().join(alice.channel(), String::new());
        std::thread::sleep(Duration::from_millis(50));
        (alice.channel() == 1 && bob.channel() == 1).then_some(())
    });
    let (l, r) = listen(&mut bob, &alice, 60);
    assert!(l > 3000.0 && (l - r).abs() < 1.0, "briefing: {l} {r}");
    alice_game.send("setSoundSystemMasterOverride:0,");
    listen(&mut bob, &alice, 20);
    assert_eq!(listen(&mut bob, &alice, 20), (0.0, 0.0), "the mission has started");
    bob.hold_talk_key(false);

    // Alice's game ends and starts again.
    alice_game.quit();
    wait_for("return from the mission", || (alice.channel() == 0).then_some(()));
    let mut alice_game = start_alice();
    alice_game.send("ping:");
    alice_game.expect("pong:");
    alice_game.quit();

    // Refusals.
    bob.network.disconnect();
    bob.state.lock().config.password = "wrong".into();
    bob.network.connect();
    let problem = |p: &Player| wait_for("refusal", || p.state.lock().problems.get("connection").cloned());
    assert_eq!(problem(&bob), "Wrong server password.");
    bob.network.disconnect();
    server.stop(&runtime);
    let other = Identity::generate().unwrap();
    let _server = wait_for("port", || serve(&runtime, address, &other));
    bob.network.connect();
    assert_eq!(problem(&bob), IDENTITY_CHANGED);
}

/// Carries packets to `server` with 20 ms delay each way, dropping `loss` percent
/// of them; 100 cuts the line.
fn rough_line(server: SocketAddr, loss: Arc<AtomicU32>) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let address = front.local_addr().unwrap();
    let pass = move |from: &UdpSocket, onward: &dyn Fn(&[u8], SocketAddr)| {
        let mut buffer = [0u8; 2048];
        let mut dice = 12345u32;
        let mut held: std::collections::VecDeque<(Instant, Vec<u8>, SocketAddr)> = Default::default();
        from.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
        loop {
            // Errors are timeouts, or Windows reporting a port that has closed.
            if let Ok((n, who)) = from.recv_from(&mut buffer) {
                dice = dice.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if (dice >> 16) % 100 >= loss.load(Ordering::Relaxed) {
                    held.push_back((Instant::now() + Duration::from_millis(20), buffer[..n].to_vec(), who));
                }
            }
            while held.front().is_some_and(|h| h.0 <= Instant::now()) {
                let (_, packet, who) = held.pop_front().unwrap();
                onward(&packet, who);
            }
        }
    };
    std::thread::spawn(move || {
        let lines = std::cell::RefCell::new(std::collections::HashMap::<SocketAddr, Arc<UdpSocket>>::new());
        let listen = front.clone();
        pass.clone()(&listen, &|packet, client| {
            let mut lines = lines.borrow_mut();
            let line = lines.entry(client).or_insert_with(|| {
                let line = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
                let (back, front, pass) = (line.clone(), front.clone(), pass.clone());
                std::thread::spawn(move || {
                    pass(&back, &|packet, _| {
                        let _ = front.send_to(packet, client);
                    })
                });
                line
            });
            let _ = line.send_to(packet, server);
        })
    });
    address
}

#[test]
fn a_bad_connection() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &Identity::generate().unwrap()).unwrap();
    let loss = Arc::new(AtomicU32::new(0));
    let names = |n: &str| pipe::Names {
        from_us: format!(r"\\.\pipe\acre_bad_{}_{n}_from", std::process::id()),
        to_us: format!(r"\\.\pipe\acre_bad_{}_{n}_to", std::process::id()),
        logs: None,
    };
    let alice = Player::new("Alice", rough_line(server.address, loss.clone()), &names("alice"));
    let mut bob = Player::new("Bob", server.address, &names("bob"));
    alice.state.lock().join(2, "range".into());
    bob.state.lock().join(2, "range".into());
    wait_for("both in the channel", || (alice.channel() == 2 && bob.channel() == 2).then_some(()));

    let report = |p: &Player| p.state.lock().online().unwrap().report();
    assert_eq!(report(&alice).loss_in, None);
    bob.hold_talk_key(true);
    loss.store(15, Ordering::Relaxed);
    let (l, _) = listen(&mut bob, &alice, 600);
    let r = report(&alice);
    println!("{r:?}");
    assert!(l > 2500.0, "still understandable: {l}");
    let heard = r.loss_in.unwrap();
    assert!((0.08..0.23).contains(&heard), "15% expected, {heard}");
    assert!((38.0..90.0).contains(&(r.ping.as_secs_f32() * 1000.0)), "{:?}", r.ping);
    assert!(r.connected > Duration::from_secs(5));
    assert!(report(&bob).loss_out < 0.02);
    // Bob can see that it is Alice's line that is bad, not his own.
    let seen = |p: &Player, id: u16| p.state.lock().online().unwrap().person(id).and_then(|x| x.quality).unwrap();
    println!("as seen by Bob: Alice {:?}, himself {:?}", seen(&bob, alice.id()), seen(&bob, bob.id()));
    assert_eq!(seen(&bob, alice.id()).grade(), Grade::Poor);
    assert_eq!(seen(&bob, bob.id()).grade(), Grade::Good);
    assert_eq!(seen(&alice, bob.id()).grade(), Grade::Good);

    // The line goes dead and comes back; nobody touches anything.
    loss.store(100, Ordering::Relaxed);
    let cut = Instant::now();
    while alice.state.lock().online().is_some() {
        assert!(cut.elapsed() < Duration::from_secs(12), "drop not noticed");
        listen(&mut bob, &alice, 10);
    }
    println!("noticed after {:?}", cut.elapsed());
    wait_for("countdown", || alice.state.lock().retry_at);
    loss.store(0, Ordering::Relaxed);
    let back = Instant::now();
    while !alice.state.lock().online().is_some_and(|o| o.my_channel() == 2) {
        assert!(back.elapsed() < Duration::from_secs(20), "not back");
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("back after {:?}", back.elapsed());
    assert_eq!(alice.state.lock().drops, 1);
    assert!(!alice.state.lock().problems.contains_key("connection"));
    let (l, _) = listen(&mut bob, &alice, 60);
    assert!(l > 3000.0, "heard again: {l}");
}

/// Runs the helper and the listener for a while; returns loudness per ear.
fn hear(voice: &mut acre_client::test_voice::TestVoice, speaker: &mut Player, frames: usize) -> (f64, f64) {
    let start = Instant::now();
    let (mut left, mut right) = (0f64, 0f64);
    for n in 0..frames {
        voice.frame();
        speaker.hum();
        let mut out = [0i16; FRAME * 2];
        let mut s = speaker.state.lock();
        s.tick();
        s.render(&mut out, 2);
        drop(s);
        out.chunks(2).for_each(|f| {
            left = left.max((f[0] as f64).abs());
            right = right.max((f[1] as f64).abs());
        });
        std::thread::sleep(
            (start + Duration::from_millis(10 * (n as u64 + 1))).saturating_duration_since(Instant::now()),
        );
    }
    (left, right)
}

#[test]
fn a_test_voice() {
    use acre_client::test_voice::TestVoice;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &Identity::generate().unwrap()).unwrap();
    let names =
        pipe::Names { from_us: r"\\.\pipe\acre_solo_from".into(), to_us: r"\\.\pipe\acre_solo_to".into(), logs: None };
    let mut me = Player::new("Me", server.address, &names);
    let mut game = Game::stand_in(&names);
    game.send("getClientID:2:3,765,");
    game.send("updateSelf:0,0,0,0,1,0,0,");
    wait_for("ACRE channel", || (me.channel() == 1).then_some(()));

    let sample: Vec<f32> = (0..FRAME * 60).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let config = me.state.lock().config.clone();
    let mut voice = TestVoice::new(&config, sample).unwrap();
    wait_for("the helper to follow", || {
        voice.frame();
        voice.state.lock().online().is_some_and(|o| o.my_channel() == 1).then_some(())
    });
    let id = voice.state.lock().online().unwrap().id;

    // Direct speech, from the soldier's place on the right.
    assert!(voice.command("something else").is_none());
    voice.command("crate-test:2:99,direct-talk,").unwrap();
    hear(&mut voice, &mut me, 10);
    game.expect(&format!("remoteStartSpeaking:{id},0,2:99,0,,"));
    game.send(&format!("updateSpeakingData:d,{id},0,1,3,0,0,-1,0,0,"));
    let (l, r) = hear(&mut voice, &mut me, 40);
    assert!(r > 500.0 && r > 2.0 * l, "{l} {r}");
    hear(&mut voice, &mut me, 60);
    game.expect(&format!("remoteStopSpeaking:{id},2:99,0,,"));

    // On the radio.
    voice.command("crate-test:2:99,radio-talk,acre_prc343_id_2").unwrap();
    hear(&mut voice, &mut me, 10);
    game.expect(&format!("remoteStartSpeaking:{id},0,2:99,1,acre_prc343_id_2,"));
    game.send(&format!("updateSpeakingData:r,{id},0,1,1,1,0,0,-2,0,0,"));
    let (l, r) = hear(&mut voice, &mut me, 40);
    assert!(l > 1000.0 && r < 0.05 * l, "{l} {r}");
    voice.command("crate-test:2:99,quiet,").unwrap();
    hear(&mut voice, &mut me, 30);
    game.expect(&format!("remoteStopSpeaking:{id},2:99,1,acre_prc343_id_2,"));
    assert_eq!(hear(&mut voice, &mut me, 20), (0.0, 0.0));

    // Repeating what I say, once I am done.
    voice.command("crate-test:2:99,direct-repeat,").unwrap();
    me.hold_talk_key(true);
    hear(&mut voice, &mut me, 50);
    assert!(game.poll().is_none_or(|m| !m.starts_with("remoteStart")));
    me.hold_talk_key(false);
    hear(&mut voice, &mut me, 80);
    game.expect(&format!("remoteStartSpeaking:{id},0,2:99,0,,"));
    game.send(&format!("updateSpeakingData:d,{id},0,1,1,0,0,-1,0,0,"));
    let (_, r) = hear(&mut voice, &mut me, 25);
    assert!(r > 500.0, "{r}");
}

/// The whole path from microphone to ear, with a real voice at very different
/// volumes. Set ACRE_SPEECH_WAV to a 48 kHz mono recording of someone talking.
#[test]
fn everyone_is_equally_loud() {
    let Ok(file) = std::env::var("ACRE_SPEECH_WAV") else { return };
    let speech = acre_core::sound::parse_wav(&std::fs::read(file).unwrap()).unwrap();
    let play = &|scale: f32, automatic: bool| {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &Identity::generate().unwrap()).unwrap();
        let names = |n: &str| pipe::Names {
            from_us: format!(r"\\.\pipe\acre_l{automatic}{scale}{n}f"),
            to_us: format!(r"\\.\pipe\acre_l{automatic}{scale}{n}t"),
            logs: None,
        };
        let me = Player::new("Listener", server.address, &names("a"));
        let mut other = Player::new("Talker", server.address, &names("b"));
        other.state.lock().config.automatic_gain = automatic;
        other.state.lock().config.noise_suppression = true;
        other.hold_talk_key(true);
        let start = Instant::now();
        let mut heard = Vec::new();
        for (n, chunk) in speech.as_chunks::<FRAME>().0.iter().take(450).enumerate() {
            other.microphone.push(&chunk.iter().map(|&s| s as f32 / 32_768.0 * scale).collect::<Vec<_>>());
            let mut out = [0i16; FRAME];
            me.state.lock().render(&mut out, 1);
            heard.extend(out);
            std::thread::sleep(
                (start + Duration::from_millis(10 * (n as u64 + 1))).saturating_duration_since(Instant::now()),
            );
        }
        // Loudness of the parts with speech, after the first second.
        let powers: Vec<f64> = heard[48_000..]
            .chunks(FRAME)
            .map(|f| f.iter().map(|&s| (s as f64 / 32_768.0).powi(2)).sum::<f64>() / FRAME as f64)
            .collect();
        let top = powers.iter().cloned().fold(0.0, f64::max);
        let spoken: Vec<f64> = powers.into_iter().filter(|p| *p > top / 1000.0).collect();
        10.0 * (spoken.iter().sum::<f64>() / spoken.len() as f64).log10()
    };
    // The faintest is about what the largest amplification can make up for.
    let scales = [0.07, 0.3, 2.0];
    let (plain, level) = std::thread::scope(|scope| {
        let run = |automatic| scales.map(|s| scope.spawn(move || play(s, automatic)));
        let (plain, level) = (run(false), run(true));
        (plain.map(|t| t.join().unwrap()), level.map(|t| t.join().unwrap()))
    });
    println!("without: {plain:.1?} dB\nwith:    {level:.1?} dB");
    let spread = |x: &[f64; 3]| x.iter().cloned().fold(f64::MIN, f64::max) - x.iter().cloned().fold(f64::MAX, f64::min);
    assert!(spread(&plain) > 20.0);
    assert!(spread(&level) < 3.0);
}

/// Bob talks, and Alice's microphone picks up her speakers. How loud is he in what comes
/// back to him, after a few seconds?
fn echo(remove: bool) -> f64 {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &Identity::generate().unwrap()).unwrap();
    let names = pipe::Names {
        from_us: format!(r"\\.\pipe\acre_echo_{}_{remove}_from", std::process::id()),
        to_us: format!(r"\\.\pipe\acre_echo_{}_{remove}_to", std::process::id()),
        logs: None,
    };
    let mut alice = Player::new("Alice", server.address, &names);
    alice.state.lock().config.echo_cancellation = remove;
    alice.hold_talk_key(true);
    let from = runtime.block_on(async { endpoint_at(Ipv4Addr::LOCALHOST) }).unwrap();
    let bob = runtime.block_on(Dummy::join(&from, server.address, "Bob", "sesame")).unwrap();
    let mut ear = Decoder::new().unwrap();
    let (mut encoder, mut noise) = (Encoder::new().unwrap(), 1u32);
    // It takes 40 ms from the speakers to the microphone.
    let mut air = std::collections::VecDeque::from(vec![0f32; FRAME * 4]);
    let (start, mut returned) = (Instant::now(), 0f64);
    for n in 0..500u32 {
        // Hiss that swells and fades, as speech does.
        let swell = (n as f32 * 0.1).sin().max(0.0) * 9000.0;
        let hiss: [i16; PACKET] = std::array::from_fn(|_| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (((noise >> 16) as f32 / 32_768.0 - 1.0) * swell) as i16
        });
        let voice = Voice { sequence: n as u16, last: false, opus: encoder.encode(&hiss).into() };
        bob.connection.send_datagram(voice.to_server()).unwrap();
        let mut out = [0i16; FRAME * 2];
        alice.state.lock().render(&mut out, 2);
        air.extend(out.chunks(2).map(|f| f[0] as f32 / 32_768.0 * 0.4));
        alice.microphone.push(&air.drain(..FRAME).collect::<Vec<_>>());
        let next = start + Duration::from_millis(10) * (n + 1);
        while let Ok(back) =
            runtime.block_on(async { tokio::time::timeout_at(next.into(), bob.connection.read_datagram()).await })
        {
            let opus = Voice::from_server(back.unwrap()).unwrap().1.opus;
            assert_eq!(codec::length(&opus), PACKET);
            let heard = ear.decode(Some(&opus), false, PACKET);
            if n >= 300 {
                returned += heard.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
            }
        }
    }
    // A server from before gets what it has room for.
    alice.state.lock().voice_packet = codec::LONG_PACKET;
    (0..10).for_each(|_| alice.hum());
    let long = async {
        while let Ok(back) = bob.connection.read_datagram().await {
            if codec::length(&Voice::from_server(back).unwrap().1.opus) == codec::LONG_PACKET {
                return;
            }
        }
    };
    runtime.block_on(async { tokio::time::timeout(Duration::from_secs(3), long).await }).unwrap();
    (returned / (200 * FRAME) as f64).sqrt()
}

#[test]
fn an_echo_goes_no_further() {
    let (with, without) = std::thread::scope(|scope| {
        let removed = scope.spawn(|| echo(true));
        (echo(false), removed.join().unwrap())
    });
    println!("echo: {with:.0}, removed: {without:.0}");
    assert!(with > 300.0, "{with}");
    assert!(without < with / 10.0, "{with} {without}");
}

/// Alice in a mission of 120, with 20 of them on the radio at the same time.
#[test]
fn a_full_server() {
    const OTHERS: usize = 119;
    const TALKERS: usize = 20;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = serve(&runtime, ([127, 0, 0, 1], 0).into(), &Identity::generate().unwrap()).unwrap();
    let names = pipe::Names {
        from_us: format!(r"\\.\pipe\acre_full_{}_from", std::process::id()),
        to_us: format!(r"\\.\pipe\acre_full_{}_to", std::process::id()),
        logs: None,
    };
    let alice = Player::new("Alice", server.address, &names);
    let mut game = Game::stand_in(&names);
    game.send("setSetting:disableTS3ChannelSwitch,0,");
    wait_for("ACRE channel", || (alice.channel() == 1).then_some(()));

    // The others arrive all at once, each from an address of their own.
    let arrival = Instant::now();
    let joining: Vec<_> = (0..OTHERS)
        .map(|n| {
            let address = server.address;
            runtime.spawn(async move {
                let from = endpoint_at(Ipv4Addr::new(127, 0, 2, n as u8 + 1)).unwrap();
                let mut other = Dummy::join(&from, address, &format!("Player {n}"), "sesame").await.unwrap();
                other.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
                other
            })
        })
        .collect();
    let mut others: Vec<Dummy> = joining.into_iter().map(|j| runtime.block_on(j).unwrap()).collect();
    wait_for("everyone", || {
        let state = alice.state.lock();
        let users = &state.online().unwrap().users;
        (users.values().filter(|u| u.channel == 1).count() == OTHERS + 1).then_some(())
    });
    assert!(arrival.elapsed() < Duration::from_secs(5), "{:?}", arrival.elapsed());

    // This is about Alice's PC. The server and everybody's ears are not on it in reality,
    // and passing 20 voices to all of them would keep a small computer busy.
    for other in &mut others[TALKERS..] {
        runtime.block_on(other.say(&ToServer::Join { channel: 0, password: String::new() })).unwrap();
    }

    game.send("updateSelf:0,0,0,0,1,0,0,");
    for other in &mut others[..TALKERS] {
        let id = other.id;
        let start = format!("ext_remoteStartSpeaking:{id},0,2:{id},1,ACRE_PRC343_ID_1,");
        runtime.block_on(other.say(&ToServer::Plugin(start))).unwrap();
        game.expect(&format!("remoteStartSpeaking:{id},0,2:{id},1,ACRE_PRC343_ID_1,"));
        game.send(&format!("updateSpeakingData:r,{id},0,1,1,1,0,0,2,0,0,"));
    }

    let mut encoder = Encoder::new().unwrap();
    let start = Instant::now();
    let (mut times, mut loudness) = (Vec::new(), 0f64);
    for n in 0..300u32 {
        // As the real game does. On a slow machine this takes long enough to pass for the
        // end of the mission otherwise.
        if n % 50 == 0 {
            game.send("ping:");
        }
        let hum: [i16; PACKET] =
            std::array::from_fn(|i| (((n as usize * PACKET + i) as f32 * 0.04).sin() * 3000.0) as i16);
        let voice = Voice { sequence: n as u16, last: false, opus: encoder.encode(&hum).into() }.to_server();
        others[..TALKERS].iter().for_each(|o| o.connection.send_datagram(voice.clone()).unwrap());
        let mut out = [0i16; FRAME * 2];
        let began = Instant::now();
        let mut state = alice.state.lock();
        state.tick();
        state.render(&mut out, 2);
        drop(state);
        times.push(began.elapsed());
        if n > 150 {
            loudness += out.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / out.len() as f64;
        }
        let next = start + Duration::from_millis(10) * (n + 1);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let state = alice.state.lock();
    let report = state.online().unwrap().report();
    assert!((loudness / 149.0).sqrt() > 500.0, "{loudness}");
    assert!(report.loss_in.unwrap() < 0.01, "{report:?}");
    times.sort_unstable();
    println!("10 ms of sound took {:?}, {:?} at 99 %", times[150], times[297]);
    // Far from running late, on slow machines too.
    assert!(times[150] < Duration::from_millis(4), "{:?}", times[150]);
}
