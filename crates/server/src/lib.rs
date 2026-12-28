//! The voice server: channels, presence, and relaying voice and ACRE messages.

use acre_proto::*;
use anyhow::{bail, Context, Result};
use bytes::Bytes;
use parking_lot::Mutex;
use quinn::{Connection, Endpoint};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Semaphore};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Shown to users once connected.
    pub name: String,
    /// UDP address and port to listen on.
    pub listen: SocketAddr,
    /// Needed to connect; empty for an open server.
    pub password: String,
    pub max_users: usize,
    /// Say so when there is a new version. Nothing is installed by itself.
    pub check_for_updates: bool,
    /// Bandwidth of one voice, 24 to 160 kbit/s.
    pub voice_kbps: u32,
    /// The first channel is where people arrive.
    pub channels: Vec<ChannelConfig>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelConfig {
    pub name: String,
    pub password: String,
}

impl Default for Config {
    fn default() -> Self {
        let channel = |name: &str| ChannelConfig { name: name.into(), password: String::new() };
        Self {
            name: "CRATE".into(),
            listen: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            password: String::new(),
            max_users: 128,
            check_for_updates: true,
            voice_kbps: 64,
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
        let write = |p: &Path, data: &[u8]| -> Result<()> {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(p).and_then(|mut f| f.write_all(data)).with_context(|| format!("writing {}", p.display()))
        };
        write(&key, &made.key)?;
        write(&cert, &made.certificate)?;
        Ok(made)
    }
}

struct Peer {
    user: User,
    about: Person,
    /// Its client's level of EXTRAS.
    level: u8,
    control: mpsc::Sender<Bytes>,
    connection: Connection,
}

struct Shared {
    config: Config,
    peers: Mutex<(BTreeMap<u16, Peer>, u16)>,
}

impl Shared {
    fn tell(peer: &Peer, message: &Bytes) {
        // A client that cannot keep up with control traffic is out of step for good.
        if peer.control.try_send(message.clone()).is_err() {
            peer.connection.close(1u32.into(), b"too slow");
        }
    }

    /// Only those whose client knows about it.
    fn everyone_from(level: u8, peers: &BTreeMap<u16, Peer>, message: &ToClient) {
        let message = encode(message);
        peers.values().filter(|p| p.level >= level).for_each(|p| Self::tell(p, &message));
    }

    fn everyone(peers: &BTreeMap<u16, Peer>, message: &ToClient) {
        let message = encode(message);
        peers.values().for_each(|p| Self::tell(p, &message));
    }
}

pub struct Server {
    endpoint: Endpoint,
    shared: Arc<Shared>,
}

impl Server {
    /// Must be called within a Tokio runtime.
    pub fn bind(config: Config, identity: &Identity) -> Result<Self> {
        if config.channels.is_empty() {
            bail!("the configuration needs at least one channel");
        }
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
            // Late voice is useless voice: keep queues short.
            .datagram_send_buffer_size(48 * 1024);
        quic.transport_config(Arc::new(transport));
        let endpoint =
            Endpoint::server(quic, config.listen).with_context(|| format!("listening on {}", config.listen))?;
        Ok(Self { endpoint, shared: Arc::new(Shared { config, peers: Mutex::new((BTreeMap::new(), 0)) }) })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Runs until `stop` completes, then says goodbye to everyone.
    pub async fn serve(self, stop: impl Future<Output = ()>) {
        tokio::select! {
            _ = self.accept() => {}
            _ = stop => {}
        }
        self.endpoint.close(0u32.into(), b"server stopped");
        let _ = tokio::time::timeout(Duration::from_secs(2), self.endpoint.wait_idle()).await;
    }

    async fn accept(&self) {
        let waiting = Arc::new(Semaphore::new(64));
        while let Some(incoming) = self.endpoint.accept().await {
            if !incoming.remote_address_validated() {
                // Makes the caller prove it owns its address before we spend effort.
                let _ = incoming.retry();
                continue;
            }
            let Ok(permit) = waiting.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let shared = self.shared.clone();
            tokio::spawn(async move {
                let address = incoming.remote_address();
                if let Err(e) = session(shared, incoming, permit).await {
                    println!("{address}: {e:#}");
                }
            });
        }
    }
}

fn same_password(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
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

    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens + (now - self.at).as_secs_f64() * self.rate).min(self.burst);
        self.at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

async fn session(
    shared: Arc<Shared>,
    incoming: quinn::Incoming,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<()> {
    let limit = Duration::from_secs(10);
    let connection = tokio::time::timeout(limit, incoming.accept()?).await??;
    let (mut send, mut receive_stream) = tokio::time::timeout(limit, connection.accept_bi()).await??;
    let hello = tokio::time::timeout(limit, receive_greeting::<ToServer>(&mut receive_stream)).await??;
    let (hello, level) = hello.unzip();
    let refusal = match &hello {
        Some(ToServer::Hello { version, .. }) if *version != VERSION => {
            Some(format!("This server speaks protocol {VERSION}, your client {version}. Please update."))
        }
        Some(ToServer::Hello { password, .. }) if !same_password(password, &shared.config.password) => {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Some("Wrong server password.".to_owned())
        }
        Some(ToServer::Hello { name, .. }) if tidy_name(name).is_empty() => Some("Please choose a name.".to_owned()),
        Some(ToServer::Hello { .. }) => None,
        _ => bail!("no greeting"),
    };
    let Some(ToServer::Hello { name, .. }) = hello else { unreachable!() };

    let (control, mut outbox) = mpsc::channel::<Bytes>(1024);
    let admitted = match refusal {
        Some(r) => Err(r),
        None => admit(&shared, &connection, control, tidy_name(&name), level.unwrap_or(0)),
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
    drop(permit);
    println!("{}: {name:?} joined as #{id}", connection.remote_address());

    let writer = async {
        while let Some(message) = outbox.recv().await {
            send.write_all(&message).await?;
        }
        anyhow::Ok(())
    };
    let reader = async {
        let mut allowance = Allowance::new(100.0, 300.0);
        while let Some(message) = receive::<ToServer>(&mut receive_stream).await? {
            if !allowance.take() {
                bail!("flooding");
            }
            handle(&shared, id, message)?;
        }
        anyhow::Ok(())
    };
    let voice = async {
        // 50 packets a second is normal speech.
        let mut allowance = Allowance::new(75.0, 100.0);
        loop {
            let packet = connection.read_datagram().await?;
            if allowance.take() {
                relay_voice(&shared, id, &packet);
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let result = tokio::select! { r = writer => r, r = reader => r, r = voice => r };

    {
        let mut peers = shared.peers.lock();
        peers.0.remove(&id);
        Shared::everyone(&peers.0, &ToClient::Left(id));
    }
    connection.close(0u32.into(), b"");
    println!("#{id} {name:?} left{}", result.err().map(|e| format!(" ({e:#})")).unwrap_or_default());
    Ok(())
}

fn admit(
    shared: &Shared,
    connection: &Connection,
    control: mpsc::Sender<Bytes>,
    name: String,
    level: u8,
) -> Result<u16, String> {
    let mut guard = shared.peers.lock();
    let (peers, last_id) = &mut *guard;
    if peers.len() >= shared.config.max_users.min(60_000) {
        return Err(FULL.into());
    }
    // Ids are handed out in turn so a departed player's id is not soon reused;
    // the mod caches who owns which id.
    let id = loop {
        *last_id = last_id.checked_add(1).unwrap_or(1);
        if !peers.contains_key(last_id) {
            break *last_id;
        }
    };
    let taken = |n: &str| peers.values().any(|p| p.user.name == n);
    let name = std::iter::once(name.clone()).chain((1..).map(|i| format!("{name} ({i})"))).find(|n| !taken(n)).unwrap();
    let user = User { id, name, channel: 0, status: Status::default() };
    let about = Person { id, country: None, quality: None };
    let peer = Peer { user: user.clone(), about, level, control, connection: connection.clone() };
    Shared::everyone(peers, &ToClient::Joined(user.clone()));
    let channels = shared.config.channels.iter().enumerate();
    let welcome = ToClient::Welcome {
        id,
        server: shared.config.name.clone(),
        channels: channels
            .map(|(i, c)| Channel { id: i as u16, name: c.name.clone(), locked: !c.password.is_empty() })
            .collect(),
        users: peers.values().map(|p| p.user.clone()).chain([user]).collect(),
    };
    Shared::tell(&peer, &encode_greeting(&welcome));
    if level >= PEOPLE {
        Shared::tell(&peer, &encode(&ToClient::People(peers.values().map(|p| p.about).collect())));
    }
    if level >= BITRATE {
        Shared::tell(&peer, &encode(&ToClient::Bitrate(shared.config.voice_kbps.clamp(24, 160) * 1000)));
    }
    peers.insert(id, peer);
    Ok(id)
}

fn handle(shared: &Shared, id: u16, message: ToServer) -> Result<()> {
    let mut guard = shared.peers.lock();
    let peers = &mut guard.0;
    let Some(me) = peers.get_mut(&id) else { return Ok(()) };
    match message {
        ToServer::Hello { .. } => bail!("greeted twice"),
        ToServer::Join { channel, password } => {
            let Some(target) = shared.config.channels.get(channel as usize) else { return Ok(()) };
            if me.user.channel == channel {
                return Ok(());
            }
            if !target.password.is_empty() && !same_password(&password, &target.password) {
                let notice = ToClient::Notice(format!("Wrong password for channel \"{}\".", target.name));
                Shared::tell(me, &encode(&notice));
                return Ok(());
            }
            me.user.channel = channel;
            Shared::everyone(peers, &ToClient::Moved { id, channel });
        }
        ToServer::Status(status) => {
            if me.user.status != status {
                me.user.status = status;
                Shared::everyone(peers, &ToClient::Status { id, status });
            }
        }
        ToServer::Country(country) => {
            me.about.country = country.filter(Country::is_valid);
            let news = ToClient::People(vec![me.about]);
            Shared::everyone_from(PEOPLE, peers, &news);
        }
        ToServer::Quality(quality) => {
            me.about.quality = Some(quality);
            let news = ToClient::People(vec![me.about]);
            Shared::everyone_from(PEOPLE, peers, &news);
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
    subject == Some(id.to_string().as_str()) && text.len() <= MAX_PLUGIN_TEXT
}

fn relay_voice(shared: &Shared, id: u16, packet: &[u8]) {
    let Some(packet) = Voice::relay(id, packet) else { return };
    let guard = shared.peers.lock();
    let Some(channel) = guard.0.get(&id).map(|p| p.user.channel) else { return };
    for p in guard.0.values().filter(|p| p.user.id != id && p.user.channel == channel && !p.user.status.sound_muted) {
        let _ = p.connection.send_datagram(packet.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!((0..100).filter(|_| a.take()).count(), 5);
    }

    #[test]
    fn starter_configuration_round_trips() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap().channels.len(), 2);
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
}
