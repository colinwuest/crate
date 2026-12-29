//! The voice server: channels, presence, and relaying voice and ACRE messages.

mod bans;
mod chat;
mod congestion;
mod disk;
mod files;
mod people;
mod preview;
mod roles;
pub mod update;

use acre_proto::*;
use acre_update::{Source, Version};
use anyhow::{bail, Context, Result};
use bans::{Bans, Entry};
use bytes::Bytes;
use disk::Disk;
use files::Files;
use parking_lot::{Mutex, RwLock};
use people::People;
use quinn::{Connection, Endpoint, SendStream};
pub use roles::RoleConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, Semaphore};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Shown to users once connected.
    pub name: String,
    /// UDP address and port to listen on.
    pub listen: SocketAddr,
    /// Needed to connect; empty for an open server.
    pub password: String,
    /// Makes those who enter it administrators, who may do everything; empty for none.
    pub admin_password: String,
    pub max_users: usize,
    /// Ask GitHub for new versions. Without this nothing is installed either.
    pub check_for_updates: bool,
    /// Install them when nobody is in a mission. If not, only say so.
    pub automatic_updates: bool,
    /// Bandwidth of one voice, 24 to 160 kbit/s.
    pub voice_kbps: u32,
    /// If not, everyone has to push to talk.
    pub voice_activation: bool,
    /// Whether people can write to each other.
    pub chat: bool,
    /// Messages kept in each channel, at least 50. With 0 only until the server ends.
    pub chat_history: usize,
    /// Emoji on messages.
    pub reactions: bool,
    /// Show pictures in the chat, sent ones and those with a link to them.
    pub image_previews: bool,
    /// Whether people can send files.
    pub files: bool,
    /// Largest one.
    pub file_size_mb: u32,
    /// Room for all of them. The oldest are deleted for new ones.
    pub files_total_mb: u32,
    /// Who may do more than others, or less; the highest first. What everyone may is above.
    pub roles: Vec<RoleConfig>,
    /// The first channel is where people arrive.
    pub channels: Vec<ChannelConfig>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelConfig {
    pub name: String,
    pub password: String,
    /// Name of the channel this one is in, further up in the list; empty for none.
    pub inside: String,
    /// One character to show before the name, such as an emoji.
    pub symbol: String,
}

impl Default for Config {
    fn default() -> Self {
        let channel = |name: &str| ChannelConfig { name: name.into(), ..Default::default() };
        Self {
            name: "CRATE".into(),
            listen: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            password: String::new(),
            admin_password: String::new(),
            max_users: 128,
            check_for_updates: true,
            automatic_updates: true,
            voice_kbps: 96,
            voice_activation: true,
            chat: true,
            chat_history: 1000,
            reactions: true,
            image_previews: true,
            files: true,
            file_size_mb: 100,
            files_total_mb: 5000,
            roles: Vec::new(),
            channels: vec![channel("Lobby"), channel("ACRE")],
        }
    }
}

/// The server's certificate and key. Clients remember its fingerprint.
pub struct Identity {
    certificate: CertificateDer<'static>,
    key: Vec<u8>,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let made = rcgen::generate_simple_self_signed([TLS_NAME.to_owned()])?;
        Ok(Self { certificate: made.cert.der().clone(), key: made.signing_key.serialize_der() })
    }

    /// Loads the identity from `dir`, creating it on first use.
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let (cert, key) = (dir.join("server-cert.der"), dir.join("server-key.der"));
        if cert.exists() || key.exists() {
            // Never regenerate over half an identity: every client has it pinned.
            let read = |p: &Path| std::fs::read(p).with_context(|| format!("reading {}", p.display()));
            return Ok(Self { certificate: read(&cert)?.into(), key: read(&key)? });
        }
        let made = Self::generate()?;
        write_private(&key, &made.key)?;
        write_private(&cert, &made.certificate)?;
        Ok(made)
    }
}

impl Config {
    /// Reads `server.toml` from a folder, or puts one there to start with.
    pub fn load_or_create(folder: &Path) -> Result<Self> {
        let path = folder.join("server.toml");
        if path.exists() {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let config: Self = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
            config.channel_list().with_context(|| format!("in {}", path.display()))?;
            roles::list(&config).with_context(|| format!("in {}", path.display()))?;
            return Ok(config);
        }
        let config = Self::default();
        write_private(&path, toml::to_string_pretty(&config)?.as_bytes())?;
        println!("Wrote a starter configuration to {}", path.display());
        Ok(config)
    }

    /// The channels as clients get them, each followed by those inside it. Their ids are
    /// their places in the configuration.
    fn channel_list(&self) -> Result<Vec<Channel>> {
        let mut list: Vec<Channel> = Vec::new();
        for (id, c) in self.channels.iter().enumerate() {
            let mut symbol = tidy_name(&c.symbol).chars().collect::<Vec<_>>().into_iter();
            let (symbol, more) = (symbol.next(), symbol.next());
            if more.is_some() {
                bail!("the symbol of channel \"{}\" has to be a single character", c.name);
            }
            let (mut place, mut depth) = (list.len(), 0);
            if !c.inside.is_empty() {
                let around = list.iter().position(|o| o.name == c.inside).with_context(|| {
                    format!("channel \"{}\" is inside \"{}\", but no channel before it has that name", c.name, c.inside)
                })?;
                depth = list[around].depth.saturating_add(1);
                let after = list[around + 1..].iter().position(|o| o.depth < depth);
                place = after.map_or(list.len(), |n| around + 1 + n);
            }
            let locked = !c.password.is_empty();
            list.insert(place, Channel { id: id as u16, name: c.name.clone(), locked, depth, symbol });
        }
        if list.is_empty() {
            bail!("the configuration needs at least one channel");
        }
        Ok(list)
    }
}

/// What to say about versions newer than `known`, if anything. Then these are known, too.
pub fn update_news(source: &Source, known: &mut Version) -> Option<String> {
    match source.newer(*known) {
        Ok(Some(release)) => {
            *known = release.version().unwrap_or(*known);
            Some(format!("CRATE {} is available. To install it: crate-server --update", release.version))
        }
        Ok(None) => None,
        Err(e) => Some(format!("Could not look for updates: {e:#}")),
    }
}

/// Writes a new file that, on Unix, only its owner can read.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).and_then(|mut f| f.write_all(data)).with_context(|| format!("writing {}", path.display()))
}

struct Peer {
    user: User,
    about: Person,
    /// Not everyone has been told `about` yet.
    news: bool,
    machines: Vec<MachineId>,
    control: mpsc::Sender<Bytes>,
    connection: Connection,
    /// Their number as an author.
    author: u64,
    /// Its place in the list.
    role: u8,
    /// Whether they know messages from after CRATE 0.2.
    modern: bool,
    /// How many more messages they may send, and so on.
    writing: Allowance,
    reacting: Allowance,
    changing: Allowance,
}

impl Peer {
    fn as_author(&self) -> Author {
        Author { number: self.author, name: self.user.name.clone() }
    }

    fn member(&self) -> Member {
        Member { id: self.user.id, author: self.author, role: self.role }
    }
}

/// Seconds since 1970.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

struct Shared {
    config: Config,
    channels: Vec<Channel>,
    /// And the last id given out.
    peers: RwLock<(BTreeMap<u16, Peer>, u16)>,
    doorman: Mutex<Doorman>,
    bans: Mutex<Bans>,
    /// Who left last, as they can still be banned.
    gone: Mutex<VecDeque<(User, Vec<MachineId>)>>,
    /// The highest first, and last what everyone has; with their passwords.
    roles: Vec<(Role, String)>,
    disk: Disk,
    // Whoever needs several of these locks takes them in this order.
    talks: Mutex<chat::Talks>,
    files: Mutex<Files>,
    people: Mutex<People>,
    /// Of the last message.
    number: AtomicU64,
    /// How many files can go out, and links be opened, at the same time.
    sending: Semaphore,
    fetching: Arc<Semaphore>,
    /// Whether links may lead to computers next to this one; for tests.
    nearby_links: AtomicBool,
}

impl Shared {
    fn tell(peer: &Peer, message: &Bytes) {
        // A client that cannot keep up with control traffic is out of step for good.
        if peer.control.try_send(message.clone()).is_err() {
            peer.connection.close(1u32.into(), b"too slow");
        }
    }

    /// Country and quality of many people change all the time. One message for all of
    /// them now and then takes far less than one for each.
    async fn spread_news(&self) {
        let mut ticks = tokio::time::interval(Duration::from_millis(250));
        loop {
            ticks.tick().await;
            let peers = &mut self.peers.write().0;
            let news: Vec<_> =
                peers.values_mut().filter_map(|p| std::mem::take(&mut p.news).then_some(p.about)).collect();
            if !news.is_empty() {
                Self::everyone(peers, &ToClient::People(news));
            }
        }
    }

    fn rights(&self, peer: &Peer) -> Rights {
        self.roles[peer.role as usize].0.rights
    }

    /// Does what is better not done for each message.
    async fn tidy_up(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            self.talks.lock().tidy_up(&self.disk);
        }
    }

    /// Knows them again after a restart, and with a role that, too.
    fn remember(&self, peer: &Peer, role: Option<(&str, &str)>) {
        self.people.lock().keep(&self.disk, (peer.author, &peer.user.name), &peer.machines, role);
    }

    fn who_can_ban(&self, message: &ToClient) {
        let message = encode(message);
        self.peers.read().0.values().filter(|p| self.rights(p).ban).for_each(|p| Self::tell(p, &message));
    }

    fn modern(peers: &BTreeMap<u16, Peer>, message: &ToClient) {
        let message = encode(message);
        peers.values().filter(|p| p.modern).for_each(|p| Self::tell(p, &message));
    }

    /// Everything after that, clients from before CRATE 0.3 would not understand.
    fn welcome_modern(&self, peers: &mut BTreeMap<u16, Peer>, id: u16) {
        let me = peers.get_mut(&id).expect("just been here");
        if std::mem::replace(&mut me.modern, true) {
            return;
        }
        let me = &peers[&id];
        // For files, each on a stream of its own.
        me.connection.set_max_concurrent_bi_streams(4u32.into());
        me.connection.set_receive_window((256u32 * 1024).into());
        let roles = self.roles.iter().map(|(r, _)| r.clone()).collect();
        Self::tell(me, &encode(&ToClient::House(House { chat: self.config.chat, roles, author: me.author })));
        Self::tell(me, &encode(&ToClient::Members(peers.values().map(Peer::member).collect())));
        self.catch_up(me);
    }

    /// Of somebody who is here. With the password, if they got it by that.
    fn set_role(&self, peers: &mut BTreeMap<u16, Peer>, id: u16, role: u8, password: &str) {
        let Some(peer) = peers.get_mut(&id) else { return };
        let could_ban = self.rights(peer).ban;
        peer.role = role;
        let name = &self.roles[role as usize].0.name;
        self.remember(peer, Some((name, password)));
        let rights = self.rights(peer);
        let admin = rights.kick || rights.ban;
        let shield = admin && !peer.user.admin;
        peer.user.admin = admin;
        if rights.ban && !could_ban {
            Self::tell(peer, &encode(&ToClient::Bans(self.bans.lock().list())));
        }
        let member = peer.member();
        if shield {
            Self::everyone(peers, &ToClient::Admin(id));
        }
        Self::modern(peers, &ToClient::Members(vec![member]));
    }

    /// Forgets somebody who left or, if there is a reason to tell them, has to. In that
    /// case the connection ends once they know it.
    fn remove(&self, peers: &mut BTreeMap<u16, Peer>, id: u16, why: Option<String>) {
        let Some(peer) = peers.remove(&id) else { return };
        if let Some(why) = why {
            Self::tell(&peer, &encode(&ToClient::Dismissed(why)));
            tokio::spawn(async move {
                // They hang up when they have read it.
                let _ = tokio::time::timeout(Duration::from_secs(3), peer.connection.closed()).await;
                peer.connection.close(0u32.into(), b"");
            });
        }
        self.files.lock().drop_loose(&self.disk, peer.author);
        Self::everyone(peers, &ToClient::Left(id));
        let mut gone = self.gone.lock();
        gone.truncate(31);
        gone.push_front((peer.user, peer.machines));
    }

    fn everyone(peers: &BTreeMap<u16, Peer>, message: &ToClient) {
        let message = encode(message);
        peers.values().for_each(|p| Self::tell(p, &message));
    }
}

const SOCKET_BUFFER: usize = 4 << 20;

pub struct Server {
    endpoint: Endpoint,
    shared: Arc<Shared>,
}

impl Server {
    /// Must be called within a Tokio runtime.
    pub fn bind(config: Config, identity: &Identity) -> Result<Self> {
        let (channels, roles) = (config.channel_list()?, roles::list(&config)?);
        #[allow(deprecated)] // post-quantum key exchange would need a C toolchain
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![identity.certificate.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone())),
            )?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut quic =
            quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
        let mut transport = quinn::TransportConfig::default();
        transport
            .max_idle_timeout(Some(Duration::from_secs(15).try_into()?))
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(0u32.into())
            // What one connection can make us hold in memory.
            .stream_receive_window(65_536u32.into())
            .receive_window(65_536u32.into())
            .send_window(SEND_WINDOW)
            .datagram_receive_buffer_size(Some(64 * 1024))
            // Late voice is useless voice: keep queues short.
            .datagram_send_buffer_size(48 * 1024)
            .congestion_controller_factory(Arc::new(congestion::RoomForVoices::default()));
        // Clients need not confirm every other packet at once.
        let mut confirm = quinn::AckFrequencyConfig::default();
        confirm.ack_eliciting_threshold(10u32.into());
        transport.ack_frequency_config(Some(confirm));
        quic.transport_config(Arc::new(transport));
        let socket =
            std::net::UdpSocket::bind(config.listen).with_context(|| format!("listening on {}", config.listen))?;
        // Room for a whole mission arriving or talking at once. Systems may allow less.
        let options = socket2::SockRef::from(&socket);
        let _ = options.set_recv_buffer_size(SOCKET_BUFFER);
        let _ = options.set_send_buffer_size(SOCKET_BUFFER);
        let runtime = Arc::new(quinn::TokioRuntime);
        let endpoint = Endpoint::new(quinn::EndpointConfig::default(), Some(quic), socket, runtime)?;
        Ok(Self {
            endpoint,
            shared: Arc::new(Shared {
                talks: Mutex::new(chat::Talks::new(&config)),
                config,
                channels,
                roles,
                disk: Default::default(),
                files: Default::default(),
                people: Default::default(),
                sending: Semaphore::new(32),
                fetching: Arc::new(Semaphore::new(4)),
                nearby_links: Default::default(),
                peers: RwLock::new((BTreeMap::new(), 0)),
                doorman: Default::default(),
                bans: Default::default(),
                gone: Default::default(),
                // Not the same again after a restart, as clients may still have the old ones.
                number: AtomicU64::new(now() << 20),
            }),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Remembers bans, roles, messages and files in this folder, beginning with those that
    /// are already there. Without this, all but the files last until the server ends.
    pub fn keep_in(&self, folder: &Path) -> Result<()> {
        let (shared, config) = (&self.shared, &self.shared.config);
        *shared.bans.lock() = Bans::load(folder)?;
        let talks = chat::Talks::load(config, &folder.join("chat"))?;
        let mut people = People::load(folder)?;
        let (message, author) = talks.last();
        // The clock may have been ahead.
        shared.number.fetch_max(message, Ordering::Relaxed);
        people.skip(author);
        if config.files || config.image_previews {
            *shared.files.lock() = Files::load(&folder.join("files"), u64::from(config.files_total_mb) << 20)?;
        }
        (*shared.talks.lock(), *shared.people.lock()) = (talks, people);
        Ok(())
    }

    /// Lets links lead to this computer and those next to it. Only for tests: whoever can
    /// write a message could look around there.
    #[doc(hidden)]
    pub fn trust_nearby_links(&self) {
        self.shared.nearby_links.store(true, Ordering::Relaxed);
    }

    /// To keep an eye on it while it serves.
    pub fn watch(&self) -> Watch {
        Watch(self.shared.clone())
    }

    /// Runs until `stop` completes, then says goodbye to everyone.
    pub async fn serve(self, stop: impl Future<Output = ()>) {
        tokio::select! {
            _ = self.accept() => {}
            _ = self.shared.spread_news() => {}
            _ = self.shared.tidy_up() => {}
            _ = stop => {}
        }
        self.endpoint.close(0u32.into(), b"server stopped");
        // Who still waits at the door hears it as well; after that this ends by itself.
        self.accept().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), self.endpoint.wait_idle()).await;
        self.shared.talks.lock().tidy_up(&self.shared.disk);
        self.shared.disk.flush();
    }

    async fn accept(&self) {
        while let Some(incoming) = self.endpoint.accept().await {
            if !incoming.remote_address_validated() {
                // Makes the caller prove it owns its address before we spend effort.
                let _ = incoming.retry();
                continue;
            }
            let address = incoming.remote_address();
            let Some(visit) = Visit::begin(&self.shared, address.ip()) else {
                incoming.refuse();
                continue;
            };
            let shared = self.shared.clone();
            tokio::spawn(async move {
                if let Err(e) = session(shared.clone(), incoming, visit).await {
                    // Somebody knocking all day must not fill the disk either.
                    if shared.doorman.lock().log.take(1.0) {
                        println!("{address}: {e:#}");
                    }
                }
            });
        }
    }
}

pub struct Watch(Arc<Shared>);

impl Watch {
    /// Whether somebody is, or is about to be. Missions use channels with ACRE in their
    /// name, or one with exactly the name they ask for; so whoever is in the game counts too.
    fn in_a_mission(&self) -> bool {
        let channels = &self.0.config.channels;
        let for_missions = |c: u16| channels.get(c as usize).is_some_and(|c| c.name.contains("ACRE"));
        self.0.peers.read().0.values().any(|p| p.user.status.in_game || for_missions(p.user.channel))
    }

    /// Completes once nobody has been for that long.
    async fn quiet_for(&self, time: Duration) {
        let mut since = Instant::now();
        while since.elapsed() < time {
            tokio::time::sleep(time / 100).await;
            if self.in_a_mission() {
                since = Instant::now();
            }
        }
    }

    fn tell_everyone(&self, text: &str) {
        Shared::everyone(&self.0.peers.read().0, &ToClient::Notice(text.into()));
    }
}

/// Without giving away by its timing how much of it was right.
fn same_password(a: &str, b: &str) -> bool {
    let digest = |s: &str| ring::digest::digest(&ring::digest::SHA256, s.as_bytes());
    digest(a).as_ref().iter().zip(digest(b).as_ref()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// Keeps an eye on where connections come from. Addresses cannot be made up: each has
/// proven that it receives what we send there.
struct Doorman {
    visitors: HashMap<IpAddr, Visitor>,
    /// Everybody who has not been let in yet, in the order they came. Whoever is dropped
    /// from here has to leave.
    waiting: BTreeMap<u64, oneshot::Sender<()>>,
    arrivals: u64,
    log: Allowance,
}

struct Visitor {
    /// Connections that have not been let in yet.
    greeting: usize,
    /// Wrong passwords still allowed: for the server, for channels, and for administrators.
    logins: Allowance,
    channels: Allowance,
    admins: Allowance,
}

impl Default for Doorman {
    fn default() -> Self {
        Self { visitors: HashMap::new(), waiting: BTreeMap::new(), arrivals: 0, log: Allowance::new(5.0, 100.0) }
    }
}

impl Doorman {
    const GREETING: usize = 10;
    const WAITING: usize = 512;

    fn visitor(&mut self, address: IpAddr) -> &mut Visitor {
        let address = origin(address);
        if self.visitors.len() >= 1000 {
            self.visitors
                .retain(|_, v| v.greeting > 0 || !v.logins.is_full() || !v.channels.is_full() || !v.admins.is_full());
        }
        self.visitors.entry(address).or_insert_with(|| Visitor {
            greeting: 0,
            // Five tries, then one every 20 seconds.
            logins: Allowance::new(0.05, 5.0),
            // More, as missions may try a password by themselves.
            channels: Allowance::new(0.1, 20.0),
            admins: Allowance::new(0.05, 5.0),
        })
    }
}

/// Whoever has one IPv6 address normally has 2^64 of them.
fn origin(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(a) => Ipv6Addr::from_bits(a.to_bits() >> 64 << 64).into(),
        v4 => v4,
    }
}

/// Nobody can take all the seats alone. Except from the server's own computer: that may be
/// a tunnel through which everybody comes.
fn seat_for(address: IpAddr, others: impl Iterator<Item = IpAddr>, seats: usize) -> Result<(), String> {
    let address = origin(address);
    if !address.is_loopback() && others.filter(|o| origin(*o) == address).count() >= (seats / 2).max(8) {
        return Err("Too many people from your address are here already.".into());
    }
    Ok(())
}

/// Counts a connection until it has been let in or turned away.
struct Visit {
    shared: Arc<Shared>,
    address: IpAddr,
    number: u64,
    /// Ends when they have to make room.
    displaced: oneshot::Receiver<()>,
}

impl Visit {
    fn begin(shared: &Arc<Shared>, address: IpAddr) -> Option<Self> {
        let mut doorman = shared.doorman.lock();
        let visitor = doorman.visitor(address);
        if visitor.greeting >= Doorman::GREETING {
            return None;
        }
        visitor.greeting += 1;
        // An honest client is through in a moment. Who waits longest is not one.
        if doorman.waiting.len() >= Doorman::WAITING {
            doorman.waiting.pop_first();
        }
        doorman.arrivals += 1;
        let (number, (stay, displaced)) = (doorman.arrivals, oneshot::channel());
        doorman.waiting.insert(number, stay);
        Some(Self { shared: shared.clone(), address, number, displaced })
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        let mut doorman = self.shared.doorman.lock();
        doorman.visitor(self.address).greeting -= 1;
        doorman.waiting.remove(&self.number);
    }
}

/// Lets through bursts, but not floods.
struct Allowance {
    tokens: f64,
    rate: f64,
    burst: f64,
    at: Instant,
}

impl Allowance {
    fn new(rate: f64, burst: f64) -> Self {
        Self { tokens: burst, rate, burst, at: Instant::now() }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        self.tokens = (self.tokens + (now - self.at).as_secs_f64() * self.rate).min(self.burst);
        self.at = now;
    }

    fn take(&mut self, amount: f64) -> bool {
        self.refill();
        if self.tokens < amount {
            return false;
        }
        self.tokens -= amount;
        true
    }

    fn is_empty(&mut self) -> bool {
        self.refill();
        self.tokens < 1.0
    }

    fn is_full(&mut self) -> bool {
        self.refill();
        self.tokens >= self.burst
    }
}

/// Somebody who has been let in.
struct Guest {
    id: u16,
    name: String,
    connection: Connection,
    outbox: mpsc::Receiver<Bytes>,
    send: SendStream,
    receive: quinn::RecvStream,
}

const WRONG: &str = "Wrong server password.";

/// Judges and counts in one step, or guesses at the same moment would get around the limit.
fn login_problem(shared: &Shared, address: IpAddr, password: &str) -> Option<&'static str> {
    let mut doorman = shared.doorman.lock();
    let tries = &mut doorman.visitor(address).logins;
    if tries.is_empty() {
        return Some("Too many wrong passwords from your address. Wait a minute.");
    }
    if same_password(password, &shared.config.password) {
        return None;
    }
    tries.take(1.0);
    Some(WRONG)
}

async fn enter(shared: &Shared, incoming: quinn::Incoming) -> Result<Guest> {
    let address = incoming.remote_address();
    let greeting = async {
        let connection = incoming.accept()?.await?;
        let (send, mut incoming) = connection.accept_bi().await?;
        let hello = receive_hello(&mut incoming).await?;
        anyhow::Ok((connection, send, incoming, hello))
    };
    let greeting = tokio::time::timeout(Duration::from_secs(10), greeting).await.context("no greeting")??;
    let (connection, mut send, receive, hello) = greeting;
    let refusal = match &hello {
        Some(ToServer::Hello { version, .. }) if *version < VERSION => {
            Some("Your CRATE is too old for this server. Please update it.".to_owned())
        }
        Some(ToServer::Hello { version, .. }) if *version > VERSION => {
            Some("This server is too old for your CRATE. Whoever runs it has to update it.".to_owned())
        }
        Some(ToServer::Hello { password, name, machines, .. }) => {
            let problem = login_problem(shared, address.ip(), password);
            if problem == Some(WRONG) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let problem = problem.or(tidy_name(name).is_empty().then_some("Please choose a name."));
            let nowhere = !(1..=8).contains(&machines.len());
            problem.or(nowhere.then_some("Your client does not say which PC it runs on.")).map(str::to_owned)
        }
        _ => bail!("no greeting"),
    };
    let Some(ToServer::Hello { name, machines, .. }) = hello else { unreachable!() };
    let name = tidy_name(&name);

    let (control, outbox) = mpsc::channel::<Bytes>(1024);
    let admitted = match refusal {
        Some(r) => Err(r),
        None => admit(shared, &connection, control, name.clone(), machines),
    };
    let id = match admitted {
        Ok(id) => id,
        Err(reason) => {
            send.write_all(&encode(&ToClient::Refused(reason.clone()))).await?;
            send.finish()?;
            // Give the reason time to arrive before the connection drops.
            let _ = tokio::time::timeout(Duration::from_secs(3), connection.closed()).await;
            bail!("refused: {reason}");
        }
    };
    println!("{address}: {name:?} joined as #{id}");
    Ok(Guest { id, name, connection, outbox, send, receive })
}

async fn session(shared: Arc<Shared>, incoming: quinn::Incoming, mut visit: Visit) -> Result<()> {
    let address = incoming.remote_address();
    let guest = tokio::select! {
        guest = enter(&shared, incoming) => guest?,
        _ = &mut visit.displaced => bail!("made room for others"),
    };
    drop(visit);
    let Guest { id, name, connection, outbox, mut send, mut receive } = guest;
    let _seat = Seat { shared: &shared, id };

    let reader = async {
        // Most of it goes to everyone else, so this is multiplied.
        let mut allowance = Allowance::new(30.0, 300.0);
        while let Some(message) = acre_proto::receive::<ToServer>(&mut receive, MAX_REQUEST).await? {
            if !allowance.take(1.0) {
                bail!("flooding");
            }
            handle(&shared, id, address.ip(), message)?;
        }
        anyhow::Ok(())
    };
    let transfers = async {
        loop {
            let (send, receive) = connection.accept_bi().await?;
            let transfer = files::transfer(shared.clone(), id, connection.clone(), send, receive);
            // Whatever goes wrong there, they have been told or are gone.
            tokio::spawn(async move { drop(transfer.await) });
        }
    };
    let voice = async {
        // 100 packets a second is normal speech.
        let mut packets = Allowance::new(150.0, 200.0);
        // Half as much again as voices should take.
        let bytes = shared.config.voice_kbps.clamp(64, 160) as f64 * 1000.0 / 8.0 * 1.5;
        let mut bytes = Allowance::new(bytes, bytes);
        let end = loop {
            match connection.read_datagram().await {
                Ok(p) if packets.take(1.0) && bytes.take(p.len() as f64) => relay_voice(&shared, id, &p),
                Ok(_) => {}
                Err(e) => break e,
            }
        };
        Err(end.into())
    };
    let result =
        tokio::select! { r = tell(outbox, &mut send) => r, r = reader => r, r = voice => r, r = transfers => r };

    if !shared.peers.read().0.contains_key(&id) {
        // Dismissed; there is a limit to how long this takes.
        let _ = send.finish();
        connection.closed().await;
    }
    connection.close(0u32.into(), b"");
    println!("#{id} {name:?} left{}", result.err().map(|e| format!(" ({e:#})")).unwrap_or_default());
    Ok(())
}

async fn tell(mut outbox: mpsc::Receiver<Bytes>, send: &mut SendStream) -> Result<()> {
    loop {
        let message = outbox.recv().await.context("nothing more to say")?;
        send.write_all(&message).await?;
    }
}

/// Gives up someone's place, however their session ends.
struct Seat<'a> {
    shared: &'a Shared,
    id: u16,
}

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        self.shared.remove(&mut self.shared.peers.write().0, self.id, None);
    }
}

/// Ids are handed out in turn so a departed player's id is not soon reused; the mod caches
/// who owns which id. 0 is nobody's.
fn next_id(last: u16, taken: impl Fn(u16) -> bool) -> u16 {
    let mut id = last;
    loop {
        id = id.checked_add(1).unwrap_or(1);
        if !taken(id) {
            return id;
        }
    }
}

fn admit(
    shared: &Shared,
    connection: &Connection,
    control: mpsc::Sender<Bytes>,
    name: String,
    machines: Vec<MachineId>,
) -> Result<u16, String> {
    let mut guard = shared.peers.write();
    let (peers, last_id) = &mut *guard;
    if let Some(ban) = shared.bans.lock().find(&machines) {
        return Err(with_reason("You are banned from this server", &ban.reason));
    }
    if peers.len() >= shared.config.max_users.min(60_000) {
        return Err(FULL.into());
    }
    let others = peers.values().map(|p| p.connection.remote_address().ip());
    seat_for(connection.remote_address().ip(), others, shared.config.max_users)?;
    *last_id = next_id(*last_id, |id| peers.contains_key(&id));
    let id = *last_id;
    let taken = |n: &str| peers.values().any(|p| p.user.name == n);
    let name = std::iter::once(name.clone()).chain((1..).map(|i| format!("{name} ({i})"))).find(|n| !taken(n)).unwrap();
    let (author, role) = shared.people.lock().meet(&machines, &shared.roles);
    let rights = shared.roles[role as usize].0.rights;
    let user = User { id, name, channel: 0, status: Status::default(), admin: rights.kick || rights.ban };
    let about = Person { id, country: None, quality: None };
    let peer = Peer {
        user: user.clone(),
        about,
        news: false,
        machines,
        control,
        connection: connection.clone(),
        author,
        role,
        modern: false,
        writing: Allowance::new(0.5, 8.0),
        reacting: Allowance::new(1.0, 10.0),
        changing: Allowance::new(1.0, 20.0),
    };
    Shared::everyone(peers, &ToClient::Joined(user.clone()));
    Shared::modern(peers, &ToClient::Members(vec![peer.member()]));
    let welcome = ToClient::Welcome {
        id,
        server: shared.config.name.clone(),
        rules: Rules {
            voice_bits: shared.config.voice_kbps.clamp(24, 160) * 1000,
            voice_activation: rights.voice_activation,
            administrators: shared.roles.iter().any(|(_, password)| !password.is_empty()),
        },
        channels: shared.channels.clone(),
        users: peers.values().map(|p| p.user.clone()).chain([user]).collect(),
        people: peers.values().map(|p| p.about).collect(),
    };
    Shared::tell(&peer, &encode_welcome(&welcome, Abilities { short_packets: true, modern: true }));
    if rights.ban {
        Shared::tell(&peer, &encode(&ToClient::Bans(shared.bans.lock().list())));
    }
    peers.insert(id, peer);
    Ok(id)
}

/// "What happened: why."
fn with_reason(what: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("{what}.")
    } else {
        format!("{what}: {reason}")
    }
}

/// What only some roles can do, and not to those with a higher one. Whoever may not is not
/// listened to; the client does not offer it to them.
fn administer(shared: &Shared, me: u16, order: Order) {
    let mut guard = shared.peers.write();
    let peers = &mut guard.0;
    let Some(admin) = peers.get(&me) else { return };
    let (by, rights, role) = (admin.user.name.clone(), shared.rights(admin), admin.role);
    let allowed = if matches!(order, Order::Kick { .. }) { rights.kick } else { rights.ban };
    if !allowed {
        return;
    }
    let too_high = || Shared::tell(admin, &encode(&ToClient::Notice("Their role is higher than yours.".into())));
    match order {
        Order::Kick { id, reason } => {
            let Some(them) = peers.get(&id).filter(|_| id != me) else { return };
            if them.role < role {
                return too_high();
            }
            let name = them.user.name.clone();
            let reason = tidy(&reason, MAX_REASON);
            println!("#{id} {name:?} was kicked by {by:?}: {reason}");
            shared.remove(peers, id, Some(with_reason(&format!("{by} kicked you from this server"), &reason)));
        }
        Order::Ban { id, reason } => {
            let known = peers.get(&id).map(|p| (p.user.name.clone(), p.machines.clone()));
            let left = || shared.gone.lock().iter().find(|g| g.0.id == id).map(|g| (g.0.name.clone(), g.1.clone()));
            let Some((name, machines)) = known.or_else(left) else { return };
            let same = |p: &Peer| p.machines.iter().any(|m| machines.contains(m));
            if same(admin) {
                let own = "That is the PC you are using yourself.".to_owned();
                return Shared::tell(admin, &encode(&ToClient::Notice(own)));
            }
            // Nor those who are here from the same PC, or were.
            let theirs = shared.people.lock().meet_again(&machines, &shared.roles);
            if theirs.into_iter().chain(peers.values().filter(|p| same(p)).map(|p| p.role)).any(|r| r < role) {
                return too_high();
            }
            let reason = tidy(&reason, MAX_REASON);
            println!("#{id} {name:?} was banned by {by:?}: {reason}");
            // Under whatever name they are here as well.
            let all: Vec<u16> = peers.iter().filter(|(_, p)| same(p)).map(|(id, _)| *id).collect();
            let entry = Entry { name, by: by.clone(), reason, date: String::new(), machines };
            let why = with_reason(&format!("{by} banned you from this server"), &entry.reason);
            // Taken before they go, or they could be back before the ban counts.
            let mut bans = shared.bans.lock();
            all.into_iter().for_each(|id| shared.remove(peers, id, Some(why.clone())));
            drop(guard);
            let saved = bans.add(entry);
            drop(bans);
            tell_bans(shared, saved);
        }
        Order::LiftBan(number) => {
            drop(guard);
            let lifted = shared.bans.lock().lift(number);
            if let Ok(Some(entry)) = &lifted {
                println!("{by:?} lifted the ban of {:?}", entry.name);
            }
            tell_bans(shared, lifted.map(drop));
        }
    }
}

fn tell_bans(shared: &Shared, saved: Result<()>) {
    if let Err(e) = saved {
        println!("Bans could not be saved: {e:#}");
        let text = "The server could not save the list of bans. This change is lost when it restarts.";
        shared.who_can_ban(&ToClient::Notice(text.into()));
    }
    let list = shared.bans.lock().list();
    shared.who_can_ban(&ToClient::Bans(list));
}

fn handle(shared: &Arc<Shared>, id: u16, address: IpAddr, message: ToServer) -> Result<()> {
    let mut guard = shared.peers.write();
    let peers = &mut guard.0;
    let Some(me) = peers.get_mut(&id) else { return Ok(()) };
    match message {
        ToServer::Hello { .. } => bail!("greeted twice"),
        ToServer::Join { channel, password } => {
            let Some(target) = shared.config.channels.get(channel as usize) else { return Ok(()) };
            if me.user.channel == channel {
                return Ok(());
            }
            if !target.password.is_empty() {
                let mut doorman = shared.doorman.lock();
                let tries = &mut doorman.visitor(address).channels;
                let problem = if tries.is_empty() {
                    "Too many wrong passwords. Wait a minute.".to_owned()
                } else if !same_password(&password, &target.password) {
                    tries.take(1.0);
                    format!("Wrong password for channel \"{}\".", target.name)
                } else {
                    String::new()
                };
                if !problem.is_empty() {
                    Shared::tell(me, &encode(&ToClient::Notice(problem)));
                    return Ok(());
                }
            }
            me.user.channel = channel;
            Shared::everyone(peers, &ToClient::Moved { id, channel });
            shared.catch_up(&peers[&id]);
        }
        ToServer::Status(status) => {
            if me.user.status != status {
                me.user.status = status;
                Shared::everyone(peers, &ToClient::Status { id, status });
            }
        }
        ToServer::Country(country) => {
            me.about.country = country.filter(Country::is_valid);
            me.news = true;
        }
        ToServer::Quality(quality) => {
            me.about.quality = Some(quality);
            me.news = true;
        }
        ToServer::Admin(password) => {
            let mut doorman = shared.doorman.lock();
            let tries = &mut doorman.visitor(address).admins;
            let problem = if !shared.roles.iter().any(|(_, password)| !password.is_empty()) {
                "This server has no administrators."
            } else if tries.is_empty() {
                "Too many wrong passwords. Wait a minute."
            } else if let Some(role) = roles::for_password(&shared.roles, &password) {
                if role > me.role {
                    "Your role is higher than that already."
                } else {
                    println!("#{id} {:?} is now {:?}", me.user.name, shared.roles[role as usize].0.name);
                    shared.set_role(peers, id, role, &password);
                    return Ok(());
                }
            } else {
                tries.take(1.0);
                println!("#{id} {:?} entered a wrong password for a role", me.user.name);
                "Wrong password."
            };
            Shared::tell(me, &encode(&ToClient::Notice(problem.into())));
        }
        ToServer::Modern => shared.welcome_modern(peers, id),
        ToServer::Say { to, text, files } => shared.pass_on(peers, id, to, (&text, &files)),
        ToServer::React { to, number, emoji, on } => shared.react(peers, id, (to, number, emoji, on)),
        ToServer::Change { to, number, text } => shared.change(peers, id, to, number, text),
        ToServer::DeleteAll(author) => shared.delete_all(peers, &peers[&id], author),
        ToServer::Earlier(before) => shared.earlier(me, before),
        ToServer::GiveRole { id: whom, role } => {
            let (mine, rights, by) = (me.role, shared.rights(me), me.user.name.clone());
            // Neither to those above oneself, nor to be above oneself.
            let fits = |p: &&Peer| p.role >= mine && role >= mine && p.role != role;
            let known = shared.roles.get(role as usize).filter(|_| rights.give_roles);
            if let (Some(p), Some((new, _))) = (peers.get(&whom).filter(fits), known) {
                println!("#{whom} {:?} is now {:?}, says {by:?}", p.user.name, new.name);
                shared.set_role(peers, whom, role, "");
            }
        }
        ToServer::Order(order) => {
            drop(guard);
            administer(shared, id, order);
        }
        ToServer::Plugin(text) => {
            let channel = me.user.channel;
            if !may_say(id, &text) {
                return Ok(());
            }
            let message = encode(&ToClient::Plugin { from: id, text });
            peers
                .values()
                .filter(|p| p.user.id != id && p.user.channel == channel)
                .for_each(|p| Shared::tell(p, &message));
        }
    }
    Ok(())
}

/// Only ACRE's messages between players, and only about oneself.
fn may_say(id: u16, text: &str) -> bool {
    let about = text.split_once(':').filter(|(name, _)| name.starts_with("ext_"));
    let subject = about.and_then(|(_, rest)| rest.split(',').next());
    let plain = !text.chars().any(char::is_control);
    subject == Some(id.to_string().as_str()) && text.len() <= MAX_PLUGIN_TEXT && plain
}

fn relay_voice(shared: &Shared, id: u16, packet: &[u8]) {
    let Some(packet) = Voice::relay(id, packet) else { return };
    // Several voices can go out at the same time.
    let guard = shared.peers.read();
    let Some(channel) = guard.0.get(&id).map(|p| p.user.channel) else { return };
    for p in guard.0.values().filter(|p| p.user.id != id && p.user.channel == channel && !p.user.status.sound_muted) {
        let _ = p.connection.send_datagram(packet.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn ids_go_round() {
        assert_eq!(next_id(0, |_| false), 1);
        assert_eq!(next_id(4, |id| id == 5 || id == 6), 7);
        assert_eq!(next_id(u16::MAX, |id| id == 1), 2);
    }

    #[tokio::test]
    async fn a_broken_identity_is_an_error() {
        let identity = Identity { certificate: vec![1, 2, 3].into(), key: vec![4, 5, 6] };
        let config = Config { listen: ([127, 0, 0, 1], 0).into(), ..Config::default() };
        assert!(Server::bind(config, &identity).is_err());
    }

    #[test]
    fn nobody_speaks_for_others_or_to_the_game() {
        assert!(may_say(9, "ext_remoteStopSpeaking:9,2:9,"));
        for bad in
            ["ext_remoteStopSpeaking:8,2:8,", "ext_remoteStopSpeaking:", "gen:9,", "remoteStopSpeaking:9,", "", "9"]
        {
            assert!(!may_say(9, bad), "{bad}");
        }
        assert!(!may_say(9, &format!("ext_x:9,{}", "a".repeat(MAX_PLUGIN_TEXT))));
    }

    #[test]
    fn floods_run_dry() {
        let mut a = Allowance::new(10.0, 5.0);
        assert_eq!((0..100).filter(|_| a.take(1.0)).count(), 5);
    }

    #[test]
    fn starter_configuration_round_trips() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap().channels.len(), 2);
    }

    #[test]
    fn one_address_gets_half_the_seats() {
        let full = |address: &str, neighbour: &str, there: usize| {
            let neighbours = std::iter::repeat_n(neighbour.parse().unwrap(), there);
            seat_for(address.parse().unwrap(), neighbours, 128).is_err()
        };
        assert!(!full("192.0.2.1", "192.0.2.1", 63) && full("192.0.2.1", "192.0.2.1", 64));
        assert!(!full("192.0.2.1", "192.0.2.2", 127));
        assert!(full("2001:db8::1", "2001:db8::2", 64) && !full("2001:db8::1", "2001:db8:0:1::1", 64));
        assert!(!full("127.0.0.1", "127.0.0.1", 127) && !full("::ffff:127.0.0.1", "127.0.0.1", 127));
        assert!(seat_for([192, 0, 2, 1].into(), std::iter::repeat_n([192, 0, 2, 1].into(), 7), 2).is_ok());
    }

    #[test]
    fn channels_can_be_inside_others() {
        let list = |text: &str| {
            let config: Config = toml::from_str(text).unwrap();
            config.channel_list().map_err(|e| format!("{e:#}"))
        };
        let nested = r#"
            channels = [
                { name = "Lobby", symbol = "🏠" },
                { name = "Operations", symbol = " ⚔\uFE0F" },
                { name = "Alpha", inside = "Operations" },
                { name = "Staff", password = "x" },
                { name = "Bravo", inside = "Operations" },
                { name = "Alpha 1", inside = "Alpha" },
            ]"#;
        let shown: Vec<_> = list(nested).unwrap().into_iter().map(|c| (c.id, c.name, c.depth, c.symbol)).collect();
        let expected = [
            (0, "Lobby", 0, Some('🏠')),
            (1, "Operations", 0, Some('⚔')),
            (2, "Alpha", 1, None),
            (5, "Alpha 1", 2, None),
            (4, "Bravo", 1, None),
            (3, "Staff", 0, None),
        ];
        assert_eq!(shown, expected.map(|(id, name, depth, symbol)| (id, name.to_owned(), depth, symbol)));
        for (bad, why) in [
            ("channels = []", "at least one"),
            ("channels = [{ name = \"A\", inside = \"A\" }]", "\"A\" is inside \"A\", but no channel before it"),
            ("channels = [{ name = \"A\", symbol = \"AB\" }]", "single character"),
        ] {
            assert!(list(bad).unwrap_err().contains(why), "{bad}");
        }
    }

    #[test]
    fn identity_is_kept_and_never_silently_replaced() {
        let dir = std::env::temp_dir().join(format!("acre-identity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = Identity::load_or_create(&dir).unwrap();
        assert_eq!(Identity::load_or_create(&dir).unwrap().certificate, first.certificate);
        std::fs::remove_file(dir.join("server-key.der")).unwrap();
        assert!(Identity::load_or_create(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_configuration_is_made_once_and_checked() {
        let folder = std::env::temp_dir().join(format!("crate-server-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(Config::load_or_create(&folder).unwrap().max_users, 128);
        let path = folder.join("server.toml");
        std::fs::write(&path, "max_users = 5").unwrap();
        assert_eq!(Config::load_or_create(&folder).unwrap().max_users, 5);
        std::fs::write(&path, "max_user = 5").unwrap();
        let error = format!("{:#}", Config::load_or_create(&folder).unwrap_err());
        assert!(error.contains("server.toml") && error.contains("max_user"), "{error}");
        std::fs::write(&path, "channels = []").unwrap();
        assert!(Config::load_or_create(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn new_versions_are_announced_once() {
        let text = b"version = \"999.0.0\"\nfiles = {}\n";
        let (seal, key) = acre_dummy::sign(text);
        let releases = acre_dummy::site(BTreeMap::from([
            ("/latest/download/update.toml".to_owned(), text.to_vec()),
            ("/latest/download/update.toml.sig".to_owned(), seal),
        ]));
        let source = Source { releases, key };
        let mut known = Version::current();
        assert!(update_news(&source, &mut known).unwrap().starts_with("CRATE 999.0.0 is available"));
        assert_eq!(update_news(&source, &mut known), None);
        let nobody = Source { releases: "http://127.0.0.1:1".into(), key: vec![] };
        assert!(update_news(&nobody, &mut known).unwrap().starts_with("Could not look"));
    }

    #[test]
    fn the_doorman_knows_neighbours_and_forgets() {
        let mut d = Doorman::default();
        let v6 = |s: &str| s.parse::<IpAddr>().unwrap();
        d.visitor(v6("2001:db8::1")).logins.take(3.0);
        // The same line, and a different one.
        assert!(!d.visitor(v6("2001:db8::ffff:1")).logins.is_full());
        assert!(d.visitor(v6("2001:db8:0:1::1")).logins.is_full());
        // IPv4 in IPv6's clothes.
        d.visitor(v6("::ffff:192.0.2.1")).greeting = 1;
        assert_eq!(d.visitor(v6("192.0.2.1")).greeting, 1);
        assert_eq!(d.visitor(v6("192.0.2.2")).greeting, 0);
        for i in 0..3000 {
            d.visitor(Ipv4Addr::from_bits(i).into());
        }
        assert!(d.visitors.len() <= 1001, "{}", d.visitors.len());
        assert!(!d.visitor(v6("2001:db8::1")).logins.is_full(), "who is suspicious is remembered");
        assert_eq!(d.visitor(v6("192.0.2.1")).greeting, 1);
    }
}
