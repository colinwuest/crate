//! What people write, react and send to each other, and what their roles let them do.

use acre_dummy::{endpoint, machine, site, Dummy};
use acre_proto::*;
use acre_server::{ChannelConfig, Config, Identity, RoleConfig, Server};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

fn config() -> Config {
    let channel = |name: &str, password: &str| ChannelConfig {
        name: name.into(),
        password: password.into(),
        ..Default::default()
    };
    Config {
        listen: ([127, 0, 0, 1], 0).into(),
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

/// A server with a folder, which can end and start again.
struct Lasting {
    config: Config,
    folder: PathBuf,
    address: SocketAddr,
    running: Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>)>,
}

impl Lasting {
    async fn start(name: &str, config: Config) -> Self {
        let folder = std::env::temp_dir().join(format!("crate-chat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut this = Self { config, folder, address: ([0, 0, 0, 0], 0).into(), running: None };
        this.restart().await;
        this
    }

    async fn stop(&mut self) {
        if let Some((stop, running)) = self.running.take() {
            stop.send(()).unwrap();
            running.await.unwrap();
        }
    }

    async fn restart(&mut self) {
        self.stop().await;
        let server = Server::bind(self.config.clone(), &Identity::generate().unwrap()).unwrap();
        server.keep_in(&self.folder).unwrap();
        server.trust_nearby_links();
        self.address = server.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serve = server.serve(async { stopped.await.unwrap_or(()) });
        self.running = Some((stop, tokio::spawn(serve)));
    }

    /// Everything on the disk.
    fn text(&self) -> String {
        let read = |p: PathBuf| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let chat = std::fs::read_dir(self.folder.join("chat")).unwrap();
        chat.map(|e| read(e.unwrap().path())).chain([read(self.folder.join("people.toml"))]).collect()
    }

    /// Names of the files people have sent, without their descriptions.
    fn files(&self) -> usize {
        let all = std::fs::read_dir(self.folder.join("files")).unwrap();
        all.filter(|e| e.as_ref().unwrap().path().extension().is_none()).count()
    }
}

impl Drop for Lasting {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn join(server: SocketAddr, name: &str) -> Dummy {
    Dummy::join(&endpoint().unwrap(), server, name, "").await.unwrap()
}

async fn moved(who: &mut Dummy, whom: u16) -> u16 {
    let moved = |m: &ToClient| match m {
        ToClient::Moved { id, channel } if *id == whom => Some(*channel),
        _ => None,
    };
    who.wait(moved).await.unwrap()
}

async fn told(who: &mut Dummy) -> String {
    who.wait(|m| if let ToClient::Notice(n) = m { Some(n.clone()) } else { None }).await.unwrap()
}

/// Somebody who can read what is written.
async fn reader(server: SocketAddr, name: &str) -> Dummy {
    let mut who = join(server, name).await;
    who.say(&ToServer::Modern).await.unwrap();
    who
}

async fn write(who: &mut Dummy, to: Option<u16>, text: &str) {
    who.say(&ToServer::Say { to, text: text.into(), files: vec![] }).await.unwrap();
}

/// Everything written that arrives until it has been quiet for a moment: who wrote it,
/// whether it is old, and the text.
async fn read(who: &mut Dummy) -> Vec<(String, bool, String)> {
    let mut all = Vec::new();
    while let Some(m) = who.hear().await.unwrap() {
        if let ToClient::Said(s) = m {
            all.push((s.author.name, s.old, s.text));
        }
    }
    all
}

fn line(name: &str, old: bool, text: &str) -> (String, bool, String) {
    (name.into(), old, text.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn people_write_to_each_other() {
    let server = start(config());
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
    let private =
        |m: &ToClient| if let ToClient::Said(s) = m { Some((s.author.name.clone(), s.to, s.at)) } else { None };
    let (from, whom, at) = cat.wait(private).await.unwrap();
    assert_eq!((from.as_str(), whom), ("Ann", to));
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
    dan.say(&ToServer::Modern).await.unwrap();
    assert_eq!(read(&mut dan).await, [line("Ann", true, slots)], "once is enough");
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

    // At first one gets the latest, and then as many as one asks for.
    let mut last = String::new();
    for who in 0..15 {
        let mut writer = reader(server, &format!("W{who}")).await;
        for n in 0..8 {
            last = format!("{who} {n}");
            write(&mut writer, None, &last).await;
        }
        read(&mut writer).await;
    }
    let mut late = reader(server, "Late").await;
    let mut all: Vec<Said> = Vec::new();
    loop {
        let mut page = Vec::new();
        let more = |m: &ToClient| match m {
            ToClient::Said(s) => {
                page.push(s.clone());
                None
            }
            ToClient::Earlier(more) => Some(*more),
            _ => None,
        };
        let more = late.wait(more).await.unwrap();
        assert!(page.len() == 50 || !more);
        all.splice(0..0, page);
        if !more {
            break;
        }
        late.say(&ToServer::Earlier(all[0].number)).await.unwrap();
    }
    assert!(all.len() > 125 && all.is_sorted_by_key(|s| s.number));
    assert_eq!(all.last().unwrap().text, last);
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
        if let ToClient::Reacted { author, emoji, on, .. } = m {
            all.push((author.name, emoji, on));
        }
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn people_react_to_messages() {
    let server = start(config());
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
    let laughing = dan.wait(said).await.unwrap().reactions;
    let who: Vec<_> = laughing[0].who.iter().map(|a| a.name.as_str()).collect();
    assert_eq!((laughing.len(), laughing[0].emoji, who), (1, '😂', vec!["Bob", "Ann"]));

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

    // And nobody makes everyone's lists flicker.
    for n in 0..60 {
        dan.say(&react(None, joke.number, '🔥', n % 2 == 0)).await.unwrap();
    }
    assert!(told(&mut dan).await.contains("Too many reactions"));
    let got = reacted(&mut ann).await.len();
    assert!((8..16).contains(&got), "{got}");
}

fn said(m: &ToClient) -> Option<Said> {
    if let ToClient::Said(s) = m {
        Some(s.clone())
    } else {
        None
    }
}

fn changed(m: &ToClient) -> Option<(u64, Change)> {
    if let ToClient::Changed { number, change, .. } = m {
        Some((*number, change.clone()))
    } else {
        None
    }
}

/// Nothing of the kind comes until it has been quiet for a moment.
async fn nothing<T: std::fmt::Debug>(who: &mut Dummy, what: impl FnMut(&ToClient) -> Option<T>) {
    let came = who.wait(what).await;
    assert!(came.is_err(), "{came:?}");
}

async fn edit(who: &mut Dummy, to: Option<u16>, number: u64, text: Option<&str>) {
    who.say(&ToServer::Change { to, number, text: text.map(str::to_owned) }).await.unwrap();
}

fn role(name: &str, password: &str) -> RoleConfig {
    RoleConfig { name: name.into(), password: password.into(), ..Default::default() }
}

/// Takes a role with its password, and waits until it is theirs.
async fn become_(who: &mut Dummy, password: &str) {
    who.say(&ToServer::Admin(password.into())).await.unwrap();
    let id = who.id;
    who.wait(|m| if let ToClient::Members(all) = m { all.iter().find(|p| p.id == id).copied() } else { None })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_outlast_the_server() {
    let mut server = Lasting::start("lasting", config()).await;
    let (mut ann, mut bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    write(&mut ann, None, "I will be on tiem").await;
    let number = bob.wait(said).await.unwrap().number;
    write(&mut ann, None, "My password is sesame").await;
    let secret = bob.wait(said).await.unwrap().number;
    write(&mut ann, Some(bob.id), "between us").await;
    let private = bob.wait(said).await.unwrap().number;

    // Nobody edits what is not theirs, nor makes nothing of it.
    edit(&mut bob, None, number, Some("I will be late")).await;
    edit(&mut bob, None, number, None).await;
    edit(&mut ann, None, number, Some(" \n ")).await;
    edit(&mut ann, None, 77, Some("x")).await;
    nothing(&mut ann, changed).await;
    edit(&mut ann, None, number, Some("I will be on time")).await;
    assert_eq!(bob.wait(changed).await.unwrap(), (number, Change::Text("I will be on time".into())));
    edit(&mut ann, None, secret, None).await;
    let (which, change) = bob.wait(changed).await.unwrap();
    assert!(which == secret && matches!(change, Change::Deleted(by) if by.name == "Ann"));
    // What is deleted stays so.
    edit(&mut ann, None, secret, Some("again")).await;
    bob.say(&ToServer::React { to: None, number: secret, emoji: '👍', on: true }).await.unwrap();
    bob.say(&ToServer::React { to: None, number, emoji: '🤡', on: true }).await.unwrap();
    assert_eq!(reacted(&mut ann).await.len(), 1);
    edit(&mut ann, Some(bob.id), private, Some("just us")).await;
    assert_eq!(bob.wait(changed).await.unwrap(), (private, Change::Text("just us".into())));

    server.restart().await;
    let text = server.text();
    assert!(text.contains("on time") && !text.contains("sesame") && !text.contains("tiem"), "{text}");
    assert!(!text.contains("between") && !text.contains("just us"), "is nobody else's business");
    // Under another name, but from the same PC.
    let pc = vec![machine("Ann")];
    let mut ann = Dummy::join_from_pc(&endpoint().unwrap(), server.address, "Anna", "", pc).await.unwrap();
    ann.say(&ToServer::Modern).await.unwrap();
    let author = ann.wait(|m| if let ToClient::House(h) = m { Some(h.author) } else { None }).await.unwrap();
    let first = ann.wait(said).await.unwrap();
    assert_eq!((first.author.number, first.author.name.as_str(), first.edited), (author, "Ann", true));
    assert_eq!((first.reactions[0].emoji, first.reactions[0].who[0].name.as_str()), ('🤡', "Bob"));
    assert_eq!(ann.wait(said).await.unwrap().deleted.unwrap().number, author);
    // Somebody new is not taken for one of them, nor for the author of anything.
    let mut eve = reader(server.address, "Ann").await;
    edit(&mut eve, None, first.number, None).await;
    let mut cat = reader(server.address, "Cat").await;
    let new = cat.wait(|m| if let ToClient::House(h) = m { Some(h.author) } else { None }).await.unwrap();
    assert!(new > author);
    edit(&mut cat, None, first.number, None).await;
    write(&mut ann, None, "New").await;
    let newest = loop {
        let s = cat.wait(said).await.unwrap();
        if !s.old {
            break s;
        }
    };
    assert!(newest.number > first.number);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn roles_decide_who_may_do_what() {
    let config = Config {
        admin_password: "boss".into(),
        voice_activation: false,
        roles: vec![
            RoleConfig {
                voice_activation: Some(true),
                kick: true,
                delete_messages: true,
                give_roles: true,
                color: "#e0a030".into(),
                ..role("Zeus", "olympus")
            },
            role("Member", ""),
            RoleConfig { reactions: Some(false), ..role("Guest", "") },
        ],
        ..config()
    };
    let mut server = Lasting::start("roles", config).await;
    let mut ann = reader(server.address, "Ann").await;
    let house = ann.wait(|m| if let ToClient::House(h) = m { Some(h.clone()) } else { None }).await.unwrap();
    let names: Vec<_> = house.roles.iter().map(|r| r.name.as_str()).collect();
    assert_eq!((names, house.chat), (vec!["Administrator", "Zeus", "Member", "Guest", ""], true));
    assert!(ann.rules.administrators && !ann.rules.voice_activation);
    let (mut zoe, mut bob) = (reader(server.address, "Zoe").await, reader(server.address, "Bob").await);
    become_(&mut ann, "boss").await;
    become_(&mut zoe, "olympus").await;
    ann.say(&ToServer::Admin("olympus".into())).await.unwrap();
    assert!(told(&mut ann).await.contains("higher"));

    // Nobody gives what is not theirs to give, or takes it from those above.
    let give = |id, role| ToServer::GiveRole { id, role };
    let of = |whom: u16| {
        move |m: &ToClient| {
            let ToClient::Members(all) = m else { return None };
            all.iter().find(|p| p.id == whom).map(|p| p.role)
        }
    };
    bob.wait(of(zoe.id)).await.unwrap();
    while bob.hear().await.unwrap().is_some() {}
    for (id, role) in [(bob.id, 0), (ann.id, 4), (ann.id, 1), (zoe.id, 0), (bob.id, 99), (999, 2)] {
        zoe.say(&give(id, role)).await.unwrap();
    }
    bob.say(&give(bob.id, 2)).await.unwrap();
    nothing(&mut bob, |m| if let ToClient::Members(all) = m { Some(all.clone()) } else { None }).await;
    zoe.say(&give(bob.id, 3)).await.unwrap();
    assert_eq!(bob.wait(of(bob.id)).await.unwrap(), 3);

    // One role may not react; another may kick, though not those above, and not ban.
    write(&mut ann, None, "Slot up").await;
    let number = bob.wait(said).await.unwrap().number;
    bob.say(&ToServer::React { to: None, number, emoji: '👍', on: true }).await.unwrap();
    assert_eq!(reacted(&mut zoe).await, []);
    zoe.say(&ToServer::Order(Order::Kick { id: ann.id, reason: String::new() })).await.unwrap();
    assert_eq!(told(&mut zoe).await, "Their role is higher than yours.");
    zoe.say(&ToServer::Order(Order::Ban { id: bob.id, reason: String::new() })).await.unwrap();
    nothing(&mut bob, |m| if let ToClient::Dismissed(why) = m { Some(why.clone()) } else { None }).await;

    // Messages of others can be deleted: one, all by somebody, or all.
    edit(&mut zoe, None, number, Some("Slot down")).await;
    edit(&mut zoe, None, number, None).await;
    let (_, change) = bob.wait(changed).await.unwrap();
    assert!(matches!(change, Change::Deleted(by) if by.name == "Zoe"));
    write(&mut bob, None, "spam").await;
    let bobs = zoe.wait(said).await.unwrap().author.number;
    write(&mut ann, None, "ham").await;
    bob.say(&ToServer::DeleteAll(None)).await.unwrap();
    zoe.say(&ToServer::DeleteAll(Some(bobs))).await.unwrap();
    let gone = |m: &ToClient| {
        if let ToClient::DeletedAll { author, by } = m {
            Some((*author, by.name.clone()))
        } else {
            None
        }
    };
    assert_eq!(bob.wait(gone).await.unwrap(), (Some(bobs), "Zoe".into()));
    let texts = |all: Vec<(String, bool, String)>| all.into_iter().map(|l| l.2).collect::<Vec<_>>();
    assert_eq!(texts(read(&mut reader(server.address, "Late").await).await), ["", "ham"]);
    ann.say(&ToServer::DeleteAll(None)).await.unwrap();
    bob.wait(gone).await.unwrap();
    assert_eq!(read(&mut reader(server.address, "Later").await).await, []);

    // All of that is still so after a restart, except for a password that is another now.
    for new in [false, true] {
        if new {
            server.config.admin_password = "bigboss".into();
        }
        server.restart().await;
        let mut ann = reader(server.address, "Ann").await;
        assert_eq!(ann.wait(of(ann.id)).await.unwrap(), if new { 4 } else { 0 });
        let zoe = reader(server.address, "Zoe").await;
        assert!(zoe.rules.voice_activation && zoe.users.iter().find(|u| u.id == zoe.id).unwrap().admin);
        assert_eq!(ann.wait(of(zoe.id)).await.unwrap(), 1);
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_bans_those_above_them() {
    let warden = RoleConfig { ban: true, ..role("Warden", "keys") };
    let config = Config { admin_password: "boss".into(), roles: vec![warden, role("Guest", "")], ..config() };
    let server = start(config);
    let (mut ann, mut bob) = (reader(server, "Ann").await, reader(server, "Bob").await);
    become_(&mut ann, "boss").await;
    become_(&mut bob, "keys").await;
    let ban = |id| ToServer::Order(Order::Ban { id, reason: String::new() });
    bob.say(&ban(ann.id)).await.unwrap();
    assert_eq!(told(&mut bob).await, "Their role is higher than yours.");
    // Nor after they have left.
    let id = ann.id;
    ann.connection.close(0u32.into(), b"");
    bob.wait(|m| if let ToClient::Left(who) = m { Some(*who) } else { None }).await.unwrap();
    bob.say(&ban(id)).await.unwrap();
    assert_eq!(told(&mut bob).await, "Their role is higher than yours.");
    reader(server, "Ann").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_history_nothing_outlasts_the_server() {
    let mut server = Lasting::start("forgetful", Config { chat_history: 0, ..config() }).await;
    let (mut ann, mut bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    write(&mut ann, None, "Not for long").await;
    assert_eq!(bob.wait(said).await.unwrap().text, "Not for long");
    server.restart().await;
    assert_eq!(read(&mut reader(server.address, "Cat").await).await, []);
    server.stop().await;
    assert!(!server.folder.join("chat").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_goes_on_when_it_cannot_be_saved() {
    let mut server = Lasting::start("unsaved", config()).await;
    let chat = server.folder.join("chat");
    std::fs::remove_dir_all(&chat).unwrap();
    std::fs::write(&chat, "in the way").unwrap();
    let (mut ann, mut bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    for text in ["one", "two"] {
        write(&mut ann, None, text).await;
        assert_eq!(bob.wait(said).await.unwrap().text, text);
    }
    // From before it could ask for them properly.
    let mut old = join(server.address, "Old").await;
    old.say(&ToServer::Earlier(99)).await.unwrap();
    assert_eq!(read(&mut old).await, []);
    assert_eq!(read(&mut reader(server.address, "Cat").await).await.len(), 2);
    server.stop().await;
}

/// The smallest thing that passes for a picture.
fn png() -> Vec<u8> {
    let start = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\0\0\0\0\x80".to_vec();
    [start, vec![7; 3000]].concat()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_go_with_messages() {
    let server = Lasting::start("files", Config { file_size_mb: 1, files_total_mb: 8, ..config() }).await;
    let mut server = server;
    let (mut ann, mut bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    let send = |files: Vec<u64>| ToServer::Say { to: None, text: String::new(), files };
    let plan: Vec<u8> = (0..700_000u32).map(|n| ((n * 7) >> 3) as u8).collect();
    let file = ann.put("..\\..\\Plan\u{202e}.txt", &plan).await.unwrap();
    assert_eq!((file.name.as_str(), file.size, file.picture), ("Plan.txt", 700_000, None));
    let picture = ann.put("map.png", &png()).await.unwrap();
    assert_eq!(picture.picture, Some((256, 128)));

    // Nobody writes a message with those of others, or with one twice.
    bob.say(&send(vec![file.id])).await.unwrap();
    assert!(told(&mut bob).await.contains("files are not on the server"));
    ann.say(&send(vec![file.id, file.id])).await.unwrap();
    assert!(told(&mut ann).await.contains("files are not on the server"));
    ann.say(&send(vec![file.id, picture.id])).await.unwrap();
    let message = bob.wait(said).await.unwrap();
    assert_eq!(message.files, [file.clone(), picture.clone()]);
    ann.say(&send(vec![file.id])).await.unwrap();
    assert!(told(&mut ann).await.contains("files are not on the server"));
    assert_eq!(bob.get(file.id).await.unwrap(), plan);
    // To take the text away is fine, as there is still something.
    edit(&mut ann, None, message.number, Some("Look")).await;
    edit(&mut ann, None, message.number, Some("")).await;
    bob.wait(changed).await.unwrap();
    assert_eq!(bob.wait(changed).await.unwrap().1, Change::Text(String::new()));

    // What is too large, empty, not as announced, or not there.
    let refused = |r: anyhow::Result<File>| r.unwrap_err().to_string();
    assert_eq!(refused(ann.put("a", &vec![0; (1 << 20) + 1]).await), "Files can have 1 MB here.");
    assert_eq!(refused(ann.put("a", &[]).await), "The file is empty.");
    assert!(refused(ann.put_as("a", 10, &[1; 20]).await).contains("larger than announced"));
    assert!(refused(ann.put_as("a", 20, &[1; 10]).await).contains("incomplete"));
    assert!(bob.get(file.id ^ 1).await.unwrap_err().to_string().contains("not there any more"));

    // They are still there after a restart, except for what belongs to nothing.
    ann.put("loose", b"x").await.unwrap();
    server.restart().await;
    assert_eq!(server.files(), 2);
    std::fs::write(server.folder.join("files/notes.txt"), "not from here").unwrap();
    std::fs::write(server.folder.join("files/0123456789abcdef"), "half").unwrap();
    server.restart().await;
    assert!(server.folder.join("files/notes.txt").exists() && !server.folder.join("files/0123456789abcdef").exists());
    let (mut ann, bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    assert_eq!(bob.get(picture.id).await.unwrap(), png());
    // And go with their message.
    edit(&mut ann, None, message.number, None).await;
    ann.wait(changed).await.unwrap();
    assert!(bob.get(file.id).await.is_err());
    server.stop().await;
    assert_eq!(server.files(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_fills_the_disk() {
    let mut server = Lasting::start("full", Config { file_size_mb: 3, files_total_mb: 8, ..config() }).await;
    let (mut ann, mut eve) = (reader(server.address, "Ann").await, reader(server.address, "Eve").await);
    let megabyte = vec![1; 1 << 20];
    let send = |id| ToServer::Say { to: None, text: String::new(), files: vec![id] };
    let anns = ann.put("ann", &megabyte).await.unwrap().id;
    ann.say(&send(anns)).await.unwrap();
    ann.wait(said).await.unwrap();
    // One's own oldest go first, and never more than a quarter is theirs.
    let mut eves = Vec::new();
    for _ in 0..6 {
        let id = eve.put("eve", &megabyte).await.unwrap().id;
        eve.say(&send(id)).await.unwrap();
        eves.push(id);
    }
    assert!(ann.get(anns).await.is_ok());
    let left = [eve.get(eves[3]).await.is_ok(), eve.get(eves[4]).await.is_ok(), eve.get(eves[5]).await.is_ok()];
    assert_eq!(left, [false, true, true]);
    // Under many names it works, but the server's disk does not run full.
    for i in 0..5 {
        let mut other = reader(server.address, &format!("Eve{i}")).await;
        for _ in 0..2 {
            let id = other.put("eve", &megabyte).await.unwrap().id;
            other.say(&send(id)).await.unwrap();
        }
        read(&mut other).await;
    }
    assert!(server.files() <= 8, "{}", server.files());
    // Announced, but never sent: neither forever, nor beyond one's share.
    let mut waiting = Vec::new();
    for _ in 0..2 {
        waiting.push(eve.announce("x", 1 << 20).await.unwrap());
    }
    assert!(eve.put("y", &megabyte).await.unwrap_err().to_string().contains("no room"));
    drop(waiting);
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..30 {
        if let Err(e) = eve.put("small", b"x").await {
            assert_eq!(e.to_string(), "Too many files at once.");
            server.stop().await;
            return;
        }
    }
    panic!("as many as one likes");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_can_be_switched_off() {
    let mut server = Lasting::start("no-files", Config { files: false, ..config() }).await;
    let ann = reader(server.address, "Ann").await;
    assert_eq!(ann.put("a", b"x").await.unwrap_err().to_string(), "Files can have 0 MB here.");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_pictures_are_shown() {
    let other = [png(), vec![1]].concat();
    let web =
        site([("/a.png".to_owned(), png()), ("/b.png".into(), other), ("/c.png".into(), b"<html>".into())].into());
    let quiet = RoleConfig { image_previews: Some(false), ..role("Quiet", "hush") };
    let mut server = Lasting::start("links", Config { roles: vec![quiet], ..config() }).await;
    let (mut ann, mut bob) = (reader(server.address, "Ann").await, reader(server.address, "Bob").await);
    let preview = |m: &ToClient| match changed(m) {
        Some((number, Change::Preview(file))) => Some((number, file)),
        _ => None,
    };
    write(&mut ann, None, &format!("{web}/c.png {web}/nothing.png {web}/page {web}/a.png")).await;
    let (number, first) = bob.wait(preview).await.unwrap();
    assert_eq!((first.picture, first.name.as_str()), (Some((256, 128)), "a.png"));
    assert_eq!(bob.get(first.id).await.unwrap(), png());
    // A link that goes takes its picture with it, and one that comes brings one.
    edit(&mut ann, None, number, Some(&format!("{web}/b.png"))).await;
    let second = bob.wait(preview).await.unwrap().1;
    assert!(second.link.unwrap().ends_with("/b.png"));
    assert!(bob.get(first.id).await.is_err());
    let mut late = reader(server.address, "Late").await;
    let files = late.wait(said).await.unwrap().files;
    assert_eq!(files.iter().map(|f| f.id).collect::<Vec<_>>(), [second.id]);

    // Between two, only those see it.
    write(&mut ann, Some(bob.id), &format!("{web}/a.png")).await;
    let (private, file) = bob.wait(preview).await.unwrap();
    nothing(&mut late, preview).await;
    ann.wait(|m| preview(m).filter(|p| p.0 == private)).await.unwrap();
    edit(&mut bob, Some(ann.id), private, None).await;
    ann.wait(changed).await.unwrap();
    assert!(bob.get(file.id).await.is_ok(), "is not theirs to delete");
    edit(&mut ann, Some(bob.id), private, None).await;
    ann.wait(changed).await.unwrap();
    assert!(bob.get(file.id).await.is_err());

    // Those who may not show pictures do not, however they send them.
    become_(&mut ann, "hush").await;
    write(&mut ann, None, &format!("{web}/a.png")).await;
    nothing(&mut bob, preview).await;
    assert_eq!(ann.put("a.png", &png()).await.unwrap().picture, None);
    server.stop().await;
}

/// By default a link leads nowhere near the server.
#[tokio::test(flavor = "multi_thread")]
async fn links_do_not_open_the_servers_own_network() {
    let web = site([("/a.png".to_owned(), png())].into());
    let server = start(config());
    let mut ann = reader(server, "Ann").await;
    write(&mut ann, None, &format!("{web}/a.png")).await;
    nothing(&mut ann, changed).await;
}

/// Anything at all, also in the place of a file.
#[tokio::test(flavor = "multi_thread")]
async fn nonsense_on_other_streams_ends_only_those() {
    let mut server = Lasting::start("nonsense", config()).await;
    let mut ann = reader(server.address, "Ann").await;
    let mut seed = 5u32;
    for n in 0..60 {
        let (mut send, mut receive) = ann.connection.open_bi().await.unwrap();
        let mut bytes: Vec<u8> = (0..n * 3)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        if n % 2 == 0 {
            // With the right length, so that the rest is looked at.
            bytes = [&(bytes.len() as u32).to_le_bytes()[..], &bytes].concat();
        }
        let _ = send.write_all(&bytes).await;
        let _ = send.finish();
        let _ = receive.read_to_end(1 << 20).await;
    }
    write(&mut ann, None, "still here").await;
    assert_eq!(read(&mut ann).await.len(), 1);
    assert_eq!(server.files(), 0);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_oldest_messages_go_first() {
    let mut server = Lasting::start("oldest", Config { chat_history: 3, ..config() }).await;
    let mut ann = reader(server.address, "Ann").await;
    let file = ann.put("old.txt", b"old").await.unwrap().id;
    ann.say(&ToServer::Say { to: None, text: "with a file".into(), files: vec![file] }).await.unwrap();
    read(&mut ann).await;
    assert_eq!(server.files(), 1);
    // A page of them is kept at least. Nobody may write that many at once.
    for n in 0..10 {
        let mut other = reader(server.address, &format!("W{n}")).await;
        for _ in 0..5 {
            write(&mut other, None, "x").await;
        }
        read(&mut other).await;
    }
    assert!(ann.get(file).await.is_err());
    // Somebody who leaves before they sent it does not leave it here either.
    let bob = reader(server.address, "Bob").await;
    bob.put("unsent.txt", b"unsent").await.unwrap();
    drop(bob);
    server.stop().await;
    std::fs::write(server.folder.join("files").join("00000000000000ff.new"), "half").unwrap();
    server.restart().await;
    assert_eq!(server.files(), 0);
    let mut cat = reader(server.address, "Cat").await;
    assert_eq!(read(&mut cat).await.len(), 50);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_floods_with_changes() {
    let mut ann = reader(start(config()), "Ann").await;
    for _ in 0..200 {
        ann.say(&ToServer::Change { to: None, number: 1, text: None }).await.unwrap();
    }
    assert_eq!(told(&mut ann).await, "Not changed: too much at once.");
}
