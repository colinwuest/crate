//! The server as clients see it: ones that behave, and ones that do not.

use acre_dummy::{endpoint, greeting, Dummy};
use acre_proto::*;
use acre_server::{ChannelConfig, Config, Identity, Server};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

fn config() -> Config {
    let channel = |name: &str, password: &str| ChannelConfig { name: name.into(), password: password.into() };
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
    Dummy::join(&endpoint().unwrap(), server, name, "sesame", EXTRAS).await.unwrap()
}

async fn refusal(server: SocketAddr, name: &str, password: &str) -> String {
    let result = Dummy::join(&endpoint().unwrap(), server, name, password, EXTRAS).await;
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
    assert_eq!(ann.level, EXTRAS);
    assert_eq!(ann.wait(|m| if let ToClient::Bitrate(b) = m { Some(*b) } else { None }).await.unwrap(), 160_000);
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
    assert_eq!(join(server, "Late").await.wait(known).await.unwrap(), expected);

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
async fn earlier_clients_get_only_what_they_know() {
    let server = start(config());
    for level in [0, PEOPLE] {
        let mut early = Dummy::join(&endpoint().unwrap(), server, "Early", "sesame", level).await.unwrap();
        let mut late = join(server, "Late").await;
        late.say(&ToServer::Country(Country::new("NO"))).await.unwrap();
        late.say(&ToServer::Status(Status { sound_muted: true, ..Status::default() })).await.unwrap();
        let mut people = false;
        loop {
            match early.hear().await.unwrap().expect("the status comes last") {
                ToClient::Bitrate(_) => panic!("level {level} does not know this"),
                ToClient::People(_) => people = true,
                ToClient::Status { .. } => break,
                _ => {}
            }
        }
        assert_eq!(people, level >= PEOPLE);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals() {
    let server = start(Config { max_users: 1, ..config() });
    assert_eq!(refusal(server, " \u{200b}", "sesame").await, "refused: Please choose a name.");
    let _ann = join(server, "Ann").await;
    assert_eq!(refusal(server, "Bob", "sesame").await, format!("refused: {FULL}"));

    // A client from the future.
    let connection = endpoint().unwrap().connect(server, TLS_NAME).unwrap().await.unwrap();
    let (mut send, mut incoming) = connection.open_bi().await.unwrap();
    let hello = ToServer::Hello { version: VERSION + 1, name: "Zoe".into(), password: "sesame".into() };
    send.write_all(&encode(&hello)).await.unwrap();
    let answer = receive::<ToClient>(&mut incoming, MAX_MESSAGE).await.unwrap().unwrap();
    assert!(matches!(&answer, ToClient::Refused(r) if r.contains("Please update")), "{answer:?}");

    assert!(Server::bind(Config { channels: vec![], ..config() }, &Identity::generate().unwrap()).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_cannot_be_guessed() {
    let server = start(config());
    let _ann = join(server, "Ann").await;
    // All at once, or each would cost a second.
    let guesses = ["a", "b", "sesam", "sesame1", ""].map(|g| tokio::spawn(refusal(server, "Eve", g)));
    for guess in guesses {
        assert_eq!(guess.await.unwrap(), "refused: Wrong server password.");
    }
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

#[tokio::test(flavor = "multi_thread")]
async fn nonsense_ends_the_connection() {
    let server = start(config());
    let mut ann = join(server, "Ann").await;
    let hello = |body: &[u8], claimed: u32| [&claimed.to_le_bytes(), body].concat();
    let long_name = greeting(&"x".repeat(MAX_REQUEST), "sesame", EXTRAS);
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
    for bytes in [greeting("Eve", "sesame", 0), hello(&[250; 40], 40), hello(&[], 1 << 20)] {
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
            for n in 0..100u32 {
                for i in 0..times {
                    ann.connection.send_datagram(packet((n as usize * times + i) as u16, 160)).unwrap();
                }
                tokio::time::sleep_until((start + Duration::from_millis(20) * n).into()).await;
            }
        }
    };
    assert_eq!(tokio::join!(speak(1), listen(&bob)).1.len(), 100);
    let flood = tokio::join!(speak(10), listen(&bob)).1.len();
    assert!((100..300).contains(&flood), "{flood}");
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
