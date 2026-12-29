//! Files on their way, and what can go wrong with that, without a window.

use acre_client::config::Config;
use acre_client::net::Network;
use acre_client::state::{Shared, State};
use acre_client::transfer::{self, Source};
use acre_dummy::{endpoint, Dummy};
use acre_proto::{Author, File, Said, ToServer};
use acre_server::{Identity, Server};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn soon<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(result) = attempt() {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "waited for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn shown(state: &Shared, id: u64) -> Option<(&'static str, usize)> {
    let (tell, told) = std::sync::mpsc::channel();
    transfer::picture(state, id, move |found| tell.send(found.map(|(kind, data)| (kind, data.len()))).unwrap());
    told.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn files_come_and_go() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let folder = std::env::temp_dir().join(format!("crate-transfers-{}", std::process::id()));
    let [there, here] = ["server", "client"].map(|f| folder.join(f));
    for f in [&there, &here] {
        std::fs::create_dir_all(f).unwrap();
    }
    let config = acre_server::Config {
        listen: ([127, 0, 0, 1], 0).into(),
        password: String::new(),
        file_size_mb: 200,
        files_total_mb: 600,
        ..Default::default()
    };
    let guard = runtime.enter();
    let server = Server::bind(config, &Identity::generate().unwrap()).unwrap();
    server.keep_in(&there).unwrap();
    let address = server.local_addr().unwrap();
    runtime.spawn(server.serve(std::future::pending()));
    let mut bob = runtime.block_on(Dummy::join(&endpoint().unwrap(), address, "Bob", "")).unwrap();
    runtime.block_on(bob.say(&ToServer::Modern)).unwrap();
    drop(guard);

    let config = Config { name: "Ann".into(), server: address.to_string(), ..Config::default() };
    let state = State::new(config, None).shared();
    let attach = |data: Vec<u8>, name: &str| transfer::attach(&state, None, Source::Data(name.into(), data));
    // Without a server there is nowhere to send it to.
    attach(vec![1], "a.txt");
    transfer::save(&state, File { id: 1, name: "a".into(), size: 1, picture: None, link: None }, here.clone());
    assert!(state.lock().transfers.uploads.is_empty() && shown(&state, 1).is_none());

    let mut network = Network::new(state.clone()).unwrap();
    network.connect();
    let known = || state.lock().online().filter(|o| o.rights().file_bytes > 0 && o.users.len() == 2).map(|_| ());
    soon("the server", known);

    // How far it is can be seen on the way there and back.
    let much: Vec<u8> = (0..120u32 << 20).map(|n| (n >> 7) as u8).collect();
    let path = here.join("much.bin");
    std::fs::write(&path, &much).unwrap();
    transfer::attach(&state, None, Source::Path(path));
    soon("some of it", || state.lock().transfers.uploads.first().filter(|u| u.sent > 0 && u.sent < u.size).map(|_| ()));
    let file = soon("all of it", || state.lock().transfers.uploads[0].file.clone());
    state.lock().say(None, String::new());
    assert!(state.lock().transfers.uploads.is_empty());
    transfer::save(&state, file.clone(), here.clone());
    // Once is enough.
    transfer::save(&state, file.clone(), here.clone());
    soon("some of it", || state.lock().transfers.downloads.get(&file.id).filter(|d| d.got > 0).map(|_| ()));
    let saved = |id: u64| {
        let s = state.lock();
        let d = s.transfers.downloads.get(&id)?;
        assert_eq!(d.error, None);
        d.path.clone()
    };
    let path: PathBuf = soon("the file", || saved(file.id));
    assert_eq!(path.file_name().unwrap(), "much (2).bin");
    assert!(std::fs::read(&path).unwrap() == much);
    // Gone from the folder: another time, then. Somebody else's half of a file stays.
    std::fs::remove_file(&path).unwrap();
    std::fs::write(here.join("much (2).bin.part"), "mine").unwrap();
    transfer::save(&state, file.clone(), here.clone());
    soon("the file again", || saved(file.id).filter(|p| p.ends_with("much (3).bin")));
    assert_eq!(std::fs::read(here.join("much (2).bin.part")).unwrap(), b"mine");

    // No room, no such file, not what it said it is, nowhere to put it.
    let much = |state: &Shared| state.lock().transfers.uploads.iter().find_map(|u| u.error.clone());
    for _ in 0..2 {
        transfer::attach(&state, None, Source::Path(here.join("much.bin")));
    }
    assert!(!soon("a refusal", || much(&state)).is_empty());
    state.lock().transfers.uploads.clear();
    let failed = |file: File, folder: PathBuf| {
        let id = file.id;
        transfer::save(&state, file, folder);
        soon("a failure", || state.lock().transfers.downloads.get(&id)?.error.clone())
    };
    failed(File { id: 12345, ..file.clone() }, here.clone());
    let small = runtime.block_on(bob.put("small.txt", b"not a picture")).unwrap();
    assert_eq!(failed(File { size: 3, ..small.clone() }, here.clone()), "The file is not what it was.");
    assert!(!here.join("small.txt").exists() && !here.join("small.txt.part").exists());
    failed(small.clone(), here.join("not there"));

    // Pictures: only if they are, and from memory the second time.
    let mut picture = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x05\0\0\0\x07".to_vec();
    picture.resize(100, 0);
    let image = runtime.block_on(bob.put("a.png", &picture)).unwrap();
    assert_eq!(image.picture, Some((5, 7)));
    assert_eq!([shown(&state, image.id), shown(&state, image.id)], [Some(("image/png", 100)); 2]);
    assert_eq!([shown(&state, small.id), shown(&state, file.id), shown(&state, 9)], [None; 3]);

    // So many at once, and no more.
    (0..=acre_proto::MAX_FILES).for_each(|n| attach(vec![1; 10], &format!("{n}.txt")));
    assert_eq!(state.lock().transfers.uploads.len(), acre_proto::MAX_FILES);

    // What somebody wrote who has gone can still be deleted here.
    let who = state.lock().online().unwrap().member(bob.id).unwrap().author;
    let mine = state.lock().chat.me;
    let said = Said {
        number: 5,
        author: Author { number: mine, name: "Ann".into() },
        role: String::new(),
        to: Some(bob.id),
        at: 5,
        old: false,
        text: "psst".into(),
        files: Vec::new(),
        reactions: Vec::new(),
        edited: false,
        deleted: None,
    };
    state.lock().chat.add(said, Some((who, "Bob")));
    drop(bob);
    soon("nobody else", || (state.lock().online().unwrap().users.len() == 1).then_some(()));
    let mut s = state.lock();
    s.change(Some(who), 5, Some("louder".into()));
    s.react(Some(who), 5, '👍', true);
    assert_eq!(s.chat.people[&who].lines[0].text, "psst");
    s.change(Some(who), 5, None);
    assert!(s.chat.people[&who].lines[0].deleted.is_some());
    s.change(Some(777), 5, Some("nobody".into()));
    drop(s);
    network.disconnect();
    let _ = std::fs::remove_dir_all(folder);
}
