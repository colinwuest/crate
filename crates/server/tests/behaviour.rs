//! The server as clients see it: ones that behave, and ones that do not.

use acre_dummy::{endpoint, endpoint_at, greeting, machine, Dummy};
use acre_proto::*;
use acre_server::{ChannelConfig, Config, Identity, Server};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

fn config() -> Config {
    let channel = |name: &str, password: &str| ChannelConfig {
        name: name.into(),
        password: password.into(),
        ..Default::default()
    };
    Config {
        listen: ([127, 0, 0, 1], 0).into(),
        password: "sesame".into(),
        channels: vec![channel("Lobby", ""), channel("ACRE", ""), channel("Staff", "secret")],
        ..Config::default()
    }
}

/// Runs until the test ends.
fn start(config: Config) -> SocketAddr {
    let server = Server::bind(config, &Identity::generate().unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    tokio::spawn(server.serve(std::future::pending()));
    address
}

async fn join(server: SocketAddr, name: &str) -> Dummy {
    Dummy::join(&endpoint().unwrap(), server, name, "sesame").await.unwrap()
}

async fn refusal(server: SocketAddr, name: &str, password: &str) -> String {
    let result = Dummy::join(&endpoint().unwrap(), server, name, password).await;
    result.err().expect("it let them in").to_string()
}

async fn moved(who: &mut Dummy, whom: u16) -> u16 {
    let moved = |m: &ToClient| match m {
        ToClient::Moved { id, channel } if *id == whom => Some(*channel),
        _ => None,
    };
    who.wait(moved).await.unwrap()
}

fn packet(sequence: u16, size: usize) -> bytes::Bytes {
    Voice { sequence, last: false, opus: vec![7; size].into() }.to_server()
}

/// Voice packets heard until it has been quiet for a moment.
async fn listen(who: &Dummy) -> Vec<(u16, Voice)> {
    let mut heard = Vec::new();
    while let Ok(p) = tokio::time::timeout(Duration::from_millis(300), who.connection.read_datagram()).await {
        heard.push(Voice::from_server(p.unwrap()).unwrap());
    }
    heard
}

#[tokio::test(flavor = "multi_thread")]
async fn people_come_move_and_go() {
    let server = start(Config { voice_kbps: 500, ..config() });
    let mut ann = join(server, "Ann").await;
    assert_eq!(ann.rules.voice_bits, 160_000);
    let mut second = join(server, " Ann\u{200b} ").await;
    let me = second.users.iter().find(|u| u.id == second.id).unwrap();
    assert_eq!(me.name, "Ann (1)");
    assert_eq!(second.users.len(), 2);
    assert_eq!(second.channels.iter().map(|c| c.locked).collect::<Vec<_>>(), [false, false, true]);

    // What there is to know about somebody reaches everyone, later arrivals too.
    second.say(&ToServer::Country(Country::new("NO"))).await.unwrap();
    let quality = Quality { ping_ms: 9, loss_out: 1, loss_in: None };
    second.say(&ToServer::Quality(quality)).await.unwrap();
    let id = second.id;
    let known = move |m: &ToClient| match m {
        ToClient::People(p) => p.iter().find(|p| p.id == id && p.quality.is_some()).copied(),
        _ => None,
    };
    let expected = Person { id, country: Country::new("NO"), quality: Some(quality) };
    assert_eq!(ann.wait(known).await.unwrap(), expected);
    assert!(join(server, "Late").await.people.contains(&expected));

    let muted = Status { microphone_muted: true, ..Status::default() };
    second.say(&ToServer::Status(muted)).await.unwrap();
    let status = |m: &ToClient| if let ToClient::Status { status, .. } = m { Some(*status) } else { None };
    assert_eq!(ann.wait(status).await.unwrap(), muted);

    // Joining where one is, or nowhere, does nothing.
    for channel in [0, 99, 1] {
        second.say(&ToServer::Join { channel, password: String::new() }).await.unwrap();
    }
    assert_eq!(moved(&mut ann, id).await, 1);
    second.connection.close(0u32.into(), b"");
    ann.wait(|m| (*m == ToClient::Left(id)).then_some(())).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals() {
    let server = start(Config { max_users: 1, ..config() });
    assert_eq!(refusal(server, " \u{200b}", "sesame").await, "refused: Please choose a name.");
    let _ann = join(server, "Ann").await;
    assert_eq!(refusal(server, "Bob", "sesame").await, format!("refused: {FULL}"));

    // Clients from the past and the future.
    for (hello, expected) in [
        (&b"\x00\x01\x03Ann\x06sesame\x02"[..], "Your CRATE is too old"),
        (b"\x00\x63whatever", "This server is too old"),
    ] {
        let connection = endpoint().unwrap().connect(server, TLS_NAME).unwrap().await.unwrap();
        let (mut send, mut incoming) = connection.open_bi().await.unwrap();
        send.write_all(&[&(hello.len() as u32).to_le_bytes(), hello].concat()).await.unwrap();
        let answer = receive::<ToClient>(&mut incoming, MAX_MESSAGE).await.unwrap().unwrap();
        assert!(matches!(&answer, ToClient::Refused(r) if r.starts_with(expected)), "{answer:?}");
    }

    assert!(Server::bind(Config { channels: vec![], ..config() }, &Identity::generate().unwrap()).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_cannot_be_guessed() {
    let server = start(config());
    let _ann = join(server, "Ann").await;
    // All at once, or each would cost a second. That must not get more than five through.
    let guesses = ["a", "b", "sesam", "sesame1", "", "c", "d", "e", "f"];
    let mut judged = 0;
    for guess in guesses.map(|g| tokio::spawn(refusal(server, "Eve", g))) {
        judged += usize::from(guess.await.unwrap() == "refused: Wrong server password.");
    }
    assert_eq!(judged, 5);
    // The right one no longer helps, for a while.
    assert!(refusal(server, "Eve", "sesame").await.contains("Too many"));
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_passwords_cannot_be_guessed() {
    let server = start(config());
    let mut eve = join(server, "Eve").await;
    for i in 0..40 {
        eve.say(&ToServer::Join { channel: 2, password: format!("{i}") }).await.unwrap();
    }
    eve.say(&ToServer::Join { channel: 2, password: "secret".into() }).await.unwrap();
    let (mut wrong, mut waits) = (0, 0);
    while let Some(message) = eve.hear().await.unwrap() {
        match message {
            ToClient::Notice(n) if n.starts_with("Wrong password") => wrong += 1,
            ToClient::Notice(n) if n.starts_with("Too many") => waits += 1,
            ToClient::Moved { .. } => panic!("got in"),
            _ => {}
        }
    }
    assert_eq!((wrong, waits), (20, 21));

    // With the right one at first, it is open.
    let server = start(config());
    let mut ann = join(server, "Ann").await;
    ann.say(&ToServer::Join { channel: 2, password: "secret".into() }).await.unwrap();
    let id = ann.id;
    assert_eq!(moved(&mut ann, id).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_callers_do_not_block_the_door() {
    let server = start(config());
    let from = endpoint().unwrap();
    // They connect and say nothing.
    let mut silent = Vec::new();
    for _ in 0..10 {
        silent.push(from.connect(server, TLS_NAME).unwrap().await.unwrap());
    }
    assert!(from.connect(server, TLS_NAME).unwrap().await.is_err());
    silent.clear();
    tokio::time::sleep(Duration::from_millis(300)).await;
    join(server, "Ann").await;
}

/// From many addresses, as one alone may only have a few connections open.
#[tokio::test(flavor = "multi_thread")]
async fn who_never_listens_is_dropped() {
    let server = start(config());
    let deaf = join(server, "Deaf").await;
    let mut others = Vec::new();
    for i in 0..10 {
        let other = join(server, &format!("Talker {i}")).await;
        others.push(tokio::spawn(async move {
            let head = format!("ext_x:{},", other.id);
            let text = head.clone() + &"a".repeat(MAX_PLUGIN_TEXT - head.len());
            // Unlike the first one, these listen.
            let Dummy { mut send, mut incoming, connection, .. } = other;
            let talk = async {
                for _ in 0..290 {
                    send.write_all(&encode(&ToServer::Plugin(text.clone()))).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            tokio::select! {
                () = talk => {}
                _ = async { while let Ok(Some(_)) = receive::<ToClient>(&mut incoming, MAX_MESSAGE).await {} } => {}
            }
            assert!(connection.close_reason().is_none(), "one that listens was dropped");
        }));
    }
    let reason = tokio::time::timeout(Duration::from_secs(10), deaf.connection.closed()).await.expect("still here");
    assert!(format!("{reason:?}").contains("too slow"), "{reason:?}");
    for other in others {
        other.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nonsense_ends_the_connection() {
    let server = start(config());
    let mut ann = join(server, "Ann").await;
    let hello = |body: &[u8], claimed: u32| [&claimed.to_le_bytes(), body].concat();
    let long_name = greeting(&"x".repeat(MAX_REQUEST), "sesame", vec![machine("x")]);
    let cases = [
        hello(&[], u32::MAX),
        hello(&[], MAX_REQUEST as u32 + 1),
        hello(&[250; 40], 40),
        hello(&[], 0),
        long_name,
        encode(&ToServer::Status(Status::default())).to_vec(),
    ];
    for bytes in cases {
        let connection = endpoint().unwrap().connect(server, TLS_NAME).unwrap().await.unwrap();
        let (mut send, _incoming) = connection.open_bi().await.unwrap();
        send.write_all(&bytes).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), connection.closed()).await.expect("it was tolerated");
    }
    // Once inside, too.
    for bytes in [greeting("Eve", "sesame", vec![machine("Eve")]), hello(&[250; 40], 40), hello(&[], 1 << 20)] {
        let mut eve = join(server, "Eve").await;
        let _ = eve.send.write_all(&bytes).await;
        tokio::time::timeout(Duration::from_secs(2), eve.connection.closed()).await.expect("it was tolerated");
        let id = eve.id;
        ann.wait(|m| (*m == ToClient::Left(id)).then_some(())).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn floods_hit_only_the_flooder() {
    let server = start(config());
    let mut ann = join(server, "Ann").await;
    let mut eve = join(server, "Eve").await;
    let id = eve.id;
    let flood = async {
        for i in 0..5000 {
            let status = Status { in_game: i % 2 == 0, ..Status::default() };
            if eve.say(&ToServer::Status(status)).await.is_err() {
                return;
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), eve.connection.closed()).await.expect("still here");
    };
    let mut count = 0;
    let watch = ann.wait(|m| {
        count += usize::from(matches!(m, ToClient::Status { .. }));
        (*m == ToClient::Left(id)).then_some(())
    });
    let (_, seen) = tokio::join!(flood, watch);
    seen.unwrap();
    assert!((250..500).contains(&count), "{count}");
    assert!(ann.connection.close_reason().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_acts_for_others() {
    let server = start(config());
    let (mut ann, mut bob, mut eve) = (join(server, "Ann").await, join(server, "Bob").await, join(server, "Eve").await);
    let plugin =
        |m: &ToClient| if let ToClient::Plugin { from, text } = m { Some((*from, text.clone())) } else { None };
    let own = format!("ext_remoteStopSpeaking:{},2:9,", eve.id);
    let forged = [
        format!("ext_remoteStopSpeaking:{},2:9,", ann.id),
        format!("setMuted:{},1,", eve.id),
        format!("ext_reset:{},\nsetMuted:{},1,", eve.id, ann.id),
    ];
    for text in forged.into_iter().chain([own.clone()]) {
        eve.say(&ToServer::Plugin(text)).await.unwrap();
    }
    assert_eq!(bob.wait(plugin).await.unwrap(), (eve.id, own.clone()));
    assert_eq!(ann.wait(plugin).await.unwrap(), (eve.id, own.clone()));

    // Saying the same again is no news.
    let status = Status { in_game: true, ..Status::default() };
    for _ in 0..2 {
        eve.say(&ToServer::Status(status)).await.unwrap();
    }
    let mut told = 0;
    while let Some(m) = bob.hear().await.unwrap() {
        told += usize::from(matches!(m, ToClient::Status { .. }));
    }
    assert_eq!(told, 1);

    // Only within the channel.
    ann.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
    assert_eq!(moved(&mut eve, ann.id).await, 1);
    eve.say(&ToServer::Plugin(own)).await.unwrap();
    bob.wait(plugin).await.unwrap();
    assert!(ann.wait(plugin).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn voices_stay_in_the_channel_and_within_bounds() {
    let server = start(config());
    let (ann, mut bob, mut cat) = (join(server, "Ann").await, join(server, "Bob").await, join(server, "Cat").await);
    let deaf = Status { sound_muted: true, ..Status::default() };
    cat.say(&ToServer::Status(deaf)).await.unwrap();
    bob.wait(|m| matches!(m, ToClient::Status { status, .. } if *status == deaf).then_some(())).await.unwrap();
    ann.connection.send_datagram(packet(1, 100)).unwrap();
    // Too short and too long.
    ann.connection.send_datagram(vec![0; 2].into()).unwrap();
    ann.connection.send_datagram(packet(2, MAX_OPUS + 1)).unwrap();
    let heard = listen(&bob).await;
    assert_eq!(heard.len(), 1);
    assert_eq!((heard[0].0, heard[0].1.sequence, heard[0].1.opus.len()), (ann.id, 1, 100));
    assert!(listen(&cat).await.is_empty() && listen(&ann).await.is_empty());

    // Two seconds of speech at the highest rate get through; ten times as much does not.
    let speak = |times: usize| {
        let ann = &ann;
        async move {
            let start = Instant::now();
            for n in 0..200u32 {
                for i in 0..times {
                    ann.connection.send_datagram(packet((n as usize * times + i) as u16, 80)).unwrap();
                }
                tokio::time::sleep_until((start + Duration::from_millis(10) * n).into()).await;
            }
        }
    };
    assert_eq!(tokio::join!(speak(1), listen(&bob)).1.len(), 200);
    let flood = tokio::join!(speak(10), listen(&bob)).1.len();
    assert!((200..600).contains(&flood), "{flood}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_is_announced() {
    let server = Server::bind(config(), &Identity::generate().unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(server.serve(async { drop(stopped.await) }));
    let ann = join(address, "Ann").await;
    stop.send(()).unwrap();
    let reason = tokio::time::timeout(Duration::from_secs(2), ann.connection.closed()).await.unwrap();
    assert!(format!("{reason:?}").contains("server stopped"), "{reason:?}");
    running.await.unwrap();
}

/// Passes packets on in both directions, some time later, and loses every 20th.
async fn bad_line(server: SocketAddr) -> SocketAddr {
    const DELAY: Duration = Duration::from_millis(40);
    let near = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let far = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    far.connect(server).await.unwrap();
    let address = near.local_addr().unwrap();
    let (tell, client) = tokio::sync::watch::channel(address);
    let mut tell = Some(tell);
    for (from, to, inward) in [(near.clone(), far.clone(), true), (far, near, false)] {
        let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel();
        let (client, tell) = (client.clone(), if inward { tell.take() } else { None });
        tokio::spawn(async move {
            let mut buffer = [0; 2048];
            let mut n = 0u64;
            loop {
                n += 1;
                let Ok((length, source)) = from.recv_from(&mut buffer).await else { continue };
                if let Some(tell) = &tell {
                    let _ = tell.send(source);
                }
                // Spread out, but the same every time.
                if n.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32 & 0xffff_ffff > u32::MAX as u64 / 20 {
                    let _ = queue.send((tokio::time::Instant::now() + DELAY, buffer[..length].to_vec()));
                }
            }
        });
        tokio::spawn(async move {
            while let Some((due, packet)) = queued.recv().await {
                tokio::time::sleep_until(due).await;
                let client = *client.borrow();
                let _ = if inward { to.send(&packet).await } else { to.send_to(&packet, client).await };
            }
        });
    }
    address
}

/// Many voices at once over a line that loses 5 % of everything.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_line_does_not_delay_voices() {
    const TALKERS: usize = 20;
    const PACKETS: usize = 600;
    let server = start(config());
    let bob = Dummy::join(&endpoint().unwrap(), bad_line(server).await, "Bob", "sesame").await.unwrap();
    let mut talkers = Vec::new();
    for i in 0..TALKERS {
        talkers.push(join(server, &format!("Talker {i}")).await);
    }
    let start = Instant::now();
    let talk = async {
        for n in 0..PACKETS as u32 {
            tokio::time::sleep_until((start + Duration::from_millis(10) * n).into()).await;
            for t in &talkers {
                let mut opus = vec![0; 80];
                opus[..4].copy_from_slice(&(start.elapsed().as_millis() as u32).to_le_bytes());
                let voice = Voice { sequence: n as u16, last: false, opus: opus.into() };
                t.connection.send_datagram(voice.to_server()).unwrap();
            }
        }
    };
    let hear = async {
        let mut delays = Vec::new();
        while let Ok(p) = tokio::time::timeout(Duration::from_millis(500), bob.connection.read_datagram()).await {
            let said = u32::from_le_bytes(Voice::from_server(p.unwrap()).unwrap().1.opus[..4].try_into().unwrap());
            delays.push(start.elapsed().as_millis() as u32 - said);
        }
        delays
    };
    let mut delays = tokio::join!(talk, hear).1;
    delays.sort_unstable();
    let arrived = delays.len() as f32 / (TALKERS * PACKETS) as f32;
    let late = delays[delays.len() * 95 / 100];
    println!("{:.1} % arrived, the slowest twentieth after {late} ms or more", arrived * 100.0);
    assert!(arrived > 0.92, "{arrived}");
    assert!(late < 100, "{late} ms");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_can_insist_on_push_to_talk() {
    assert!(join(start(config()), "Ann").await.rules.voice_activation);
    let strict: Config =
        toml::from_str("password = \"sesame\"\nvoice_activation = false\nlisten = \"127.0.0.1:0\"").unwrap();
    assert!(!join(start(strict), "Ann").await.rules.voice_activation);
}

async fn told(who: &mut Dummy) -> String {
    who.wait(|m| if let ToClient::Notice(n) = m { Some(n.clone()) } else { None }).await.unwrap()
}

async fn banned(who: &mut Dummy) -> Vec<Ban> {
    who.wait(|m| if let ToClient::Bans(b) = m { Some(b.clone()) } else { None }).await.unwrap()
}

async fn dismissed(who: &mut Dummy) -> String {
    who.wait(|m| if let ToClient::Dismissed(why) = m { Some(why.clone()) } else { None }).await.unwrap()
}

async fn left(who: &mut Dummy, whom: u16) {
    who.wait(|m| (*m == ToClient::Left(whom)).then_some(())).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn administrators_have_a_password() {
    let server = start(Config { admin_password: "boss".into(), ..config() });
    let mut ann = join(server, "Ann").await;
    assert!(ann.rules.administrators);
    let elsewhere = endpoint_at([127, 0, 0, 2].into()).unwrap();
    let mut eve = Dummy::join(&elsewhere, server, "Eve", "sesame").await.unwrap();
    for _ in 0..5 {
        eve.say(&ToServer::Admin("sesame".into())).await.unwrap();
        assert_eq!(told(&mut eve).await, "Wrong administrator password.");
    }
    eve.say(&ToServer::Admin("boss".into())).await.unwrap();
    assert_eq!(told(&mut eve).await, "Too many wrong passwords. Wait a minute.");

    // Without it, nothing happens.
    for nothing in [
        ToServer::Order(Order::Kick { id: ann.id, reason: String::new() }),
        ToServer::Order(Order::Ban { id: ann.id, reason: String::new() }),
        ToServer::Order(Order::LiftBan(1)),
    ] {
        eve.say(&nothing).await.unwrap();
    }
    ann.say(&ToServer::Admin("boss".into())).await.unwrap();
    assert_eq!(banned(&mut ann).await, []);
    let id = ann.id;
    eve.wait(|m| (*m == ToClient::Admin(id)).then_some(())).await.unwrap();
    let late = join(server, "Late").await;
    assert_eq!(late.users.iter().filter(|u| u.admin).map(|u| u.id).collect::<Vec<_>>(), [id]);

    let mut nobody = join(start(config()), "Bob").await;
    assert!(!nobody.rules.administrators);
    nobody.say(&ToServer::Admin(String::new())).await.unwrap();
    assert_eq!(told(&mut nobody).await, "This server has no administrators.");
}

#[tokio::test(flavor = "multi_thread")]
async fn kicks_and_bans() {
    let folder = std::env::temp_dir().join(format!("crate-behaviour-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let server = Server::bind(Config { admin_password: "boss".into(), ..config() }, &Identity::generate().unwrap());
    let server = server.unwrap();
    server.keep_bans_in(&folder).unwrap();
    let address = server.local_addr().unwrap();
    tokio::spawn(server.serve(std::future::pending()));
    let from_pc = |name: &'static str, pc: Vec<MachineId>| async move {
        Dummy::join_from_pc(&endpoint().unwrap(), address, name, "sesame", pc).await
    };
    let (mut ann, mut bob) = (join(address, "Ann").await, join(address, "Bob").await);
    let mut cat = join(address, "Cat").await;
    ann.say(&ToServer::Admin("boss".into())).await.unwrap();
    banned(&mut ann).await;

    // Not oneself, nor whom nobody knows.
    for id in [ann.id, 999] {
        ann.say(&ToServer::Order(Order::Kick { id, reason: String::new() })).await.unwrap();
    }
    ann.say(&ToServer::Order(Order::Ban { id: 999, reason: String::new() })).await.unwrap();
    ann.say(&ToServer::Order(Order::Kick { id: bob.id, reason: " too\u{202e} loud ".into() })).await.unwrap();
    assert_eq!(dismissed(&mut bob).await, "Ann kicked you from this server: too loud");
    left(&mut cat, bob.id).await;
    // Whoever does not leave is made to. Meanwhile nobody listens to them.
    bob.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
    bob.connection.send_datagram(packet(0, 50)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), bob.connection.closed()).await.unwrap();

    // They can come back, unless banned: then nobody can from that PC.
    let pc = |others: &[&str]| ["Bob"].iter().chain(others).map(|n| machine(n)).collect::<Vec<_>>();
    let mut bob = from_pc("Bob", pc(&["windows"])).await.unwrap();
    let mut double = from_pc("Double", pc(&[])).await.unwrap();
    ann.say(&ToServer::Order(Order::Ban { id: bob.id, reason: "still loud".into() })).await.unwrap();
    for who in [&mut bob, &mut double] {
        assert_eq!(dismissed(who).await, "Ann banned you from this server: still loud");
        who.connection.close(0u32.into(), b"");
    }
    let list = banned(&mut ann).await;
    assert_eq!((list.len(), list[0].name.as_str(), list[0].by.as_str()), (1, "Bob", "Ann"));
    for pc in [pc(&[]), vec![machine("new board"), machine("windows")]] {
        let refused = from_pc("Rob", pc).await.err().unwrap().to_string();
        assert_eq!(refused, "refused: You are banned from this server: still loud");
    }
    let unknown = from_pc("Rob", vec![]).await.err().unwrap().to_string();
    assert!(unknown.contains("does not say which PC"), "{unknown}");

    // Leaving quickly does not help.
    cat.connection.close(0u32.into(), b"");
    left(&mut ann, cat.id).await;
    ann.say(&ToServer::Order(Order::Ban { id: cat.id, reason: String::new() })).await.unwrap();
    assert_eq!(banned(&mut ann).await[0].name, "Cat");
    assert_eq!(refusal(address, "Cat", "sesame").await, "refused: You are banned from this server.");
    assert!(std::fs::read_to_string(folder.join("bans.toml")).unwrap().contains("still loud"));

    let own = from_pc("Second", vec![machine("Ann")]).await.unwrap();
    ann.say(&ToServer::Order(Order::Ban { id: own.id, reason: String::new() })).await.unwrap();
    assert_eq!(told(&mut ann).await, "That is the PC you are using yourself.");

    for _ in 0..2 {
        ann.say(&ToServer::Order(Order::LiftBan(list[0].number))).await.unwrap();
        assert_eq!(banned(&mut ann).await.len(), 1);
    }
    from_pc("Bob", pc(&[])).await.unwrap();

    std::fs::remove_dir_all(&folder).unwrap();
    ann.say(&ToServer::Order(Order::Ban { id: own.id + 1, reason: String::new() })).await.unwrap();
    assert!(told(&mut ann).await.contains("could not save"));
}

/// Found by attacking: 26 addresses that said nothing kept everybody else out.
#[tokio::test(flavor = "multi_thread")]
async fn a_crowd_at_the_door_makes_room() {
    let server = start(config());
    let mut crowd = Vec::new();
    for address in 1..=60 {
        let from = endpoint_at([127, 0, 4, address].into()).unwrap();
        for _ in 0..9 {
            let connecting = from.connect(server, TLS_NAME).unwrap();
            crowd.push(tokio::spawn(connecting));
        }
    }
    let mut silent = Vec::new();
    for c in crowd {
        silent.extend(c.await.unwrap());
    }
    let begin = Instant::now();
    join(server, "Ann").await;
    assert!(begin.elapsed() < Duration::from_secs(5), "{:?}", begin.elapsed());
    let gone = silent.iter().filter(|c| c.close_reason().is_some()).count();
    assert!(gone > 0, "somebody had to make room");
    silent.clear();
    tokio::time::sleep(Duration::from_millis(500)).await;
    join(server, "Bob").await;
}

/// Somebody who can read what is written.
async fn reader(server: SocketAddr, name: &str) -> Dummy {
    let mut who = join(server, name).await;
    who.say(&ToServer::ReadsChat).await.unwrap();
    who
}

async fn write(who: &mut Dummy, to: Option<u16>, text: &str) {
    who.say(&ToServer::Say { to, text: text.into() }).await.unwrap();
}

/// Everything written that arrives until it has been quiet for a moment: who wrote it,
/// whether it is old, and the text.
async fn read(who: &mut Dummy) -> Vec<(String, bool, String)> {
    let mut all = Vec::new();
    while let Some(m) = who.hear().await.unwrap() {
        if let ToClient::Said(s) = m {
            all.push((s.name, s.old, s.text));
        }
    }
    all
}

fn line(name: &str, old: bool, text: &str) -> (String, bool, String) {
    (name.into(), old, text.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn people_write_to_each_other() {
    let server = start(Config { admin_password: "boss".into(), ..config() });
    let (mut ann, mut bob, mut cat) =
        (reader(server, "Ann").await, reader(server, "Bob").await, reader(server, "Cat").await);
    // From before there was chat: must not get what it cannot read.
    let mut old = join(server, "Old").await;
    cat.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
    assert_eq!(moved(&mut ann, cat.id).await, 1);

    write(&mut ann, None, " Slots open\u{202e} \n at  18:45 ").await;
    let slots = "Slots open\nat 18:45";
    assert_eq!(read(&mut ann).await, [line("Ann", false, slots)], "that is how one knows it was sent");
    assert_eq!(read(&mut bob).await, [line("Ann", false, slots)]);
    assert_eq!(read(&mut cat).await, []);
    assert_eq!(read(&mut old).await, []);

    // Only between two, wherever they are, and not kept.
    let to = Some(cat.id);
    write(&mut ann, to, "psst").await;
    let private = |m: &ToClient| if let ToClient::Said(s) = m { Some((s.from, s.to, s.at)) } else { None };
    let (from, whom, at) = cat.wait(private).await.unwrap();
    assert_eq!((from, whom), (ann.id, to));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    assert!(now.abs_diff(at) < 10);
    assert_eq!(read(&mut ann).await, [line("Ann", false, "psst")]);
    assert_eq!(read(&mut bob).await, []);

    // To nobody, to oneself, and to somebody who could not read it.
    for (to, answer) in [(999, "have left"), (ann.id, "have left"), (old.id, "too old")] {
        write(&mut ann, Some(to), "hello?").await;
        assert!(told(&mut ann).await.contains(answer));
    }
    // Nothing, and from somebody who cannot get an answer.
    write(&mut bob, None, " \u{200b}\n ").await;
    write(&mut old, None, "x").await;
    assert_eq!(read(&mut ann).await, []);

    // Who comes later can read what was said here, but not elsewhere.
    cat.say(&ToServer::Join { channel: 0, password: String::new() }).await.unwrap();
    assert_eq!(read(&mut cat).await, [line("Ann", true, slots)]);
    let mut dan = reader(server, "Dan").await;
    dan.say(&ToServer::ReadsChat).await.unwrap();
    assert_eq!(read(&mut dan).await, [line("Ann", true, slots)], "once is enough");

    // What somebody wrote goes with them, if they had to.
    dan.say(&ToServer::Admin("boss".into())).await.unwrap();
    dan.say(&ToServer::Order(Order::Kick { id: ann.id, reason: String::new() })).await.unwrap();
    assert!(dismissed(&mut ann).await.contains("kicked"));
    assert_eq!(read(&mut reader(server, "Eve").await).await, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_written_behind_a_password_stays_there() {
    let server = start(config());
    let mut staff = reader(server, "Ann").await;
    staff.say(&ToServer::Join { channel: 2, password: "secret".into() }).await.unwrap();
    write(&mut staff, None, "Bob is on probation").await;
    let mut bob = reader(server, "Bob").await;
    bob.say(&ToServer::Join { channel: 2, password: "guess".into() }).await.unwrap();
    write(&mut bob, None, "let me in").await;
    assert_eq!(read(&mut bob).await, [line("Bob", false, "let me in")]);
    assert_eq!(read(&mut staff).await, [line("Ann", false, "Bob is on probation")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_floods_the_chat() {
    let server = start(config());
    let (mut ann, mut bob) = (reader(server, "Ann").await, reader(server, "Bob").await);
    for n in 0..60 {
        write(&mut ann, None, &format!("{n}")).await;
    }
    assert!(told(&mut ann).await.contains("too many messages"));
    let got = read(&mut bob).await.len();
    assert!((8..12).contains(&got), "{got}");
    // As long as they come, and longer than they may.
    let mut cat = reader(server, "Cat").await;
    write(&mut cat, None, &"\u{1f600}".repeat(MAX_SAID + 100)).await;
    assert_eq!(read(&mut bob).await[0].2.chars().count(), MAX_SAID);

    // Only so much is kept.
    let mut last = String::new();
    for who in 0..8 {
        let mut writer = reader(server, &format!("W{who}")).await;
        for n in 0..8 {
            last = format!("{who} {n}");
            write(&mut writer, None, &last).await;
        }
        read(&mut writer).await;
    }
    let kept = read(&mut reader(server, "Late").await).await;
    assert_eq!((kept.len(), &kept[49].2), (50, &last));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_can_be_switched_off() {
    let server = start(Config { chat: false, ..config() });
    let (mut ann, mut bob) = (reader(server, "Ann").await, reader(server, "Bob").await);
    write(&mut ann, None, "hello?").await;
    write(&mut ann, Some(bob.id), "hello?").await;
    assert_eq!((read(&mut ann).await.len(), read(&mut bob).await.len()), (0, 0));
}

/// Of each reaction that arrives: who, which, and whether it is a new one.
async fn reacted(who: &mut Dummy) -> Vec<(String, char, bool)> {
    let mut all = Vec::new();
    while let Some(m) = who.hear().await.unwrap() {
        if let ToClient::Reacted { name, emoji, on, .. } = m {
            all.push((name, emoji, on));
        }
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn people_react_to_messages() {
    let server = start(Config { admin_password: "boss".into(), ..config() });
    let (mut ann, mut bob, mut cat) =
        (reader(server, "Ann").await, reader(server, "Bob").await, reader(server, "Cat").await);
    let mut old = join(server, "Old").await;
    cat.say(&ToServer::Join { channel: 1, password: String::new() }).await.unwrap();
    assert_eq!(moved(&mut ann, cat.id).await, 1);
    let said = |m: &ToClient| if let ToClient::Said(s) = m { Some(s.clone()) } else { None };
    let react = |to, number, emoji, on| ToServer::React { to, number, emoji, on };
    write(&mut ann, None, "Nobody ever receives it").await;
    let joke = bob.wait(said).await.unwrap();
    write(&mut ann, None, "Over").await;
    let number = bob.wait(said).await.unwrap().number;
    assert!(number > joke.number);

    // Twice is once, and what is no picture is nothing. Nor from elsewhere, or to nothing.
    for (emoji, on) in [('😂', true), ('😂', true), ('x', true), ('👍', false), ('👍', true), ('👍', false)] {
        bob.say(&react(None, joke.number, emoji, on)).await.unwrap();
    }
    bob.say(&react(None, 5, '👍', true)).await.unwrap();
    bob.say(&react(Some(bob.id), joke.number, '👍', true)).await.unwrap();
    old.say(&react(None, joke.number, '👍', true)).await.unwrap();
    cat.say(&react(None, joke.number, '👍', true)).await.unwrap();
    let bobs = |emoji, on| ("Bob".to_owned(), emoji, on);
    let expected = [bobs('😂', true), bobs('👍', true), bobs('👍', false)];
    assert_eq!(reacted(&mut ann).await, expected);
    assert_eq!(reacted(&mut bob).await, expected);
    assert_eq!((reacted(&mut cat).await.len(), reacted(&mut old).await.len()), (0, 0));

    // Who comes later sees them, too.
    ann.say(&react(None, joke.number, '😂', true)).await.unwrap();
    assert_eq!(reacted(&mut bob).await.len(), 1);
    let mut dan = reader(server, "Dan").await;
    let laughing = Reaction { emoji: '😂', names: vec!["Bob".into(), "Ann".into()] };
    assert_eq!(dan.wait(said).await.unwrap().reactions, [laughing]);

    // Between two, wherever they are.
    reacted(&mut ann).await;
    write(&mut ann, Some(cat.id), "psst").await;
    let secret = cat.wait(said).await.unwrap().number;
    cat.say(&react(Some(ann.id), secret, '🤫', true)).await.unwrap();
    let whom = |m: &ToClient| if let ToClient::Reacted { to, number, .. } = m { Some((*to, *number)) } else { None };
    assert_eq!(ann.wait(whom).await.unwrap(), (Some(ann.id), secret));
    assert_eq!(cat.wait(whom).await.unwrap(), (Some(ann.id), secret));
    assert_eq!(reacted(&mut bob).await, []);
    cat.say(&react(Some(old.id), secret, '🤫', true)).await.unwrap();
    cat.say(&react(Some(999), secret, '🤫', true)).await.unwrap();
    assert_eq!((reacted(&mut cat).await.len(), reacted(&mut old).await.len()), (0, 0));

    // Those of somebody who had to leave go with them.
    dan.say(&ToServer::Admin("boss".into())).await.unwrap();
    dan.say(&ToServer::Order(Order::Kick { id: bob.id, reason: String::new() })).await.unwrap();
    dismissed(&mut bob).await;
    let left = reader(server, "Eve").await.wait(said).await.unwrap().reactions;
    assert_eq!(left, [Reaction { emoji: '😂', names: vec!["Ann".into()] }]);

    // And nobody makes everyone's lists flicker.
    for n in 0..60 {
        dan.say(&react(None, joke.number, '🔥', n % 2 == 0)).await.unwrap();
    }
    assert!(told(&mut dan).await.contains("Too many reactions"));
    let got = reacted(&mut ann).await.len();
    assert!((8..16).contains(&got), "{got}");
}
