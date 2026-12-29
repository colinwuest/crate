//! Servers that do not do what they should, and what the client makes of them.
#![cfg(windows)]

use acre_client::codec::{Encoder, LONG_PACKET, PACKET};
use acre_client::config::Config;
use acre_client::net::Network;
use acre_client::state::{Link, Shared, State};
use acre_core::FRAME;
use acre_dummy::imposter;
use acre_proto::*;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

fn connect(server: SocketAddr) -> (Shared, Network) {
    let config = Config { name: "Ann".into(), server: server.to_string(), ..Config::default() };
    let state = State::new(config, None).shared();
    let mut network = Network::new(state.clone()).unwrap();
    network.connect();
    (state, network)
}

fn until(what: &str, limit: u64, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < Duration::from_secs(limit), "waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn user(id: u16, channel: u16) -> User {
    User { id, name: format!("User {id}"), channel, status: Status::default(), admin: false }
}

fn welcome(users: Vec<User>) -> ToClient {
    let channel = |id: u16, name: &str| Channel { id, name: name.into(), locked: false, depth: 0, symbol: None };
    ToClient::Welcome {
        id: 1,
        server: "Strange".into(),
        rules: Rules { voice_bits: 64_000, voice_activation: true, administrators: false },
        channels: vec![channel(0, "ACRE"), channel(1, "Lobby")],
        users,
        people: vec![],
    }
}

#[test]
fn every_way_not_to_get_in_is_explained() {
    let runtime = Runtime::new().unwrap();
    let _guard = runtime.enter();
    let answer = |message: &ToClient| Some(encode(message).to_vec());
    let short = Duration::from_millis(100);
    let out = [encode(&welcome(vec![user(1, 0)])), encode(&ToClient::Dismissed("Ben kicked you".into()))].concat();
    // Takes what it is sent, and that is all.
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let cases = [
        (imposter(None, vec![], short).unwrap(), "connecting to 127.0.0.1"),
        (imposter(answer(&ToClient::Left(3)), vec![], short).unwrap(), "unexpected greeting from"),
        (imposter(answer(&welcome(vec![user(1, 0)])), vec![], short).unwrap(), "the server closed the connection"),
        (imposter(Some(out), vec![], Duration::from_secs(60)).unwrap(), "Ben kicked you"),
        (silent.local_addr().unwrap(), "no answer from 127.0.0.1"),
    ];
    let clients = cases.map(|(server, expected)| (connect(server), expected));
    for ((state, _network), expected) in &clients {
        // A connection that is lost is made again, so the reason comes and goes.
        let there = || state.lock().problems.get("connection").is_some_and(|p| p.contains(expected));
        until(expected, 15, there);
    }
    // Whoever was kicked is not back at once.
    let kicked = clients[3].0 .0.lock();
    assert!(matches!(kicked.link, Link::Offline) && kicked.retry_at.is_none());
}

#[test]
fn news_that_make_no_sense_do_no_harm() {
    let runtime = Runtime::new().unwrap();
    let _guard = runtime.enter();
    // It does not even list us, and mentions people nobody knows.
    let messages = [
        welcome(vec![user(5, 0), user(6, 0), user(7, 1)]),
        welcome(vec![]),
        ToClient::Refused("too late".into()),
        ToClient::Left(99),
        ToClient::Moved { id: 98, channel: 0 },
        ToClient::Status { id: 97, status: Status::default() },
        ToClient::Joined(user(8, 1)),
        ToClient::Moved { id: 8, channel: 2 },
        ToClient::Admin(96),
        ToClient::Plugin { from: 5, text: "ext_remoteStopSpeaking:5,2:5,".into() },
        ToClient::Notice("the end".into()),
    ];
    let mut encoder = Encoder::new().unwrap();
    let tone: [i16; PACKET] = std::array::from_fn(|i| ((i as f32 * 0.05).sin() * 9000.0) as i16);
    let mut datagrams = vec![bytes::Bytes::from_static(b"?")];
    for sequence in 0..20 {
        let opus = bytes::Bytes::from(encoder.encode(&tone));
        for from in [5, 6, 7, 96] {
            let voice = Voice { sequence, last: false, opus: opus.clone() }.to_server();
            datagrams.push(Voice::relay(from, &voice).unwrap());
        }
    }
    let answer = messages.iter().flat_map(|m| encode(m).to_vec()).collect();
    let server = imposter(Some(answer), datagrams, Duration::from_secs(60)).unwrap();
    let (state, _network) = connect(server);
    until("the last message", 8, || state.lock().warning.as_ref().is_some_and(|w| w.0 == "the end"));
    {
        let s = state.lock();
        let mut known: Vec<u16> = s.online().unwrap().users.keys().copied().collect();
        known.sort();
        assert_eq!(known, [5, 6, 7, 8]);
        assert_eq!(s.voice_packet, LONG_PACKET, "it did not say that it takes short ones");
    }
    // All of them play, but only those who are here, and not whom the game has muted.
    let (game, _messages) = std::sync::mpsc::sync_channel(100);
    state.lock().on_game_connected(game);
    // It wants what it has.
    state.lock().on_game_message("setTs3ChannelDetails:ACRE,secret,Strange,");
    assert_eq!(state.lock().online().unwrap().my_channel(), 0);
    state.lock().on_game_message("setSoundSystemMasterOverride:1,");
    let hear = |muted: &str| {
        state.lock().on_game_message(muted);
        let mut loudest = 0;
        for _ in 0..12 {
            let mut out = [0; FRAME * 2];
            state.lock().render(&mut out, 2);
            loudest = loudest.max(out.iter().map(|s| s.unsigned_abs()).max().unwrap());
        }
        loudest
    };
    assert!(hear("setMuted:5,0,6,1,") > 3000);
    assert_eq!(hear("setMuted:5,1,6,1,"), 0);
}
