//! The connection to the voice server.

use crate::codec;
use crate::state::{Link, Shared};
use acre_proto::*;
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use quinn::{ClientConfig, Connection, ConnectionError, Endpoint, SendStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

/// Accepts exactly the certificate seen the first time, like SSH does.
#[derive(Debug)]
struct Pinned {
    expected: Option<String>,
    seen: Mutex<Option<String>>,
    provider: Arc<CryptoProvider>,
}

fn fingerprint(certificate: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, certificate);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = fingerprint(certificate);
        let good = self.expected.as_ref().is_none_or(|e| *e == actual);
        *self.seen.lock() = Some(actual);
        if good {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Trying again will not help until the user changes something.
#[derive(Debug)]
struct Final(String);

impl std::fmt::Display for Final {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Final {}

pub struct Network {
    state: Shared,
    runtime: tokio::runtime::Runtime,
    task: Option<JoinHandle<()>>,
}

impl Network {
    pub fn new(state: Shared) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        Ok(Self { state, runtime, task: None })
    }

    /// Connects to the configured server, and keeps reconnecting if it drops.
    pub fn connect(&mut self) {
        self.disconnect();
        {
            let mut s = self.state.lock();
            s.on_offline(Link::Connecting);
            s.drops = 0;
        }
        self.task = Some(self.runtime.spawn(keep_connected(self.state.clone())));
    }

    pub fn disconnect(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
            // Wait, or the old task could still touch the state after us.
            let _ = self.runtime.block_on(t);
        }
        let mut s = self.state.lock();
        s.on_offline(Link::Offline);
        s.retry_at = None;
        s.problems.remove("connection");
        s.forget_admin_password();
        s.chat = Default::default();
        s.transfers = Default::default();
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.disconnect();
        // Lets the goodbye out, so the others see us leave at once.
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn keep_connected(state: Shared) {
    let mut delay = 1;
    loop {
        let result = session(&state).await;
        let error = result.err().unwrap_or_else(|| anyhow!("the server closed the connection"));
        let give_up = error.downcast_ref::<Final>().is_some();
        {
            let mut s = state.lock();
            let was_online = s.online().is_some();
            // Right away after a drop, then ever more patiently.
            delay = if was_online { 1 } else { (delay * 2).min(10) };
            s.drops += u32::from(was_online);
            s.retry_at = (!give_up).then(|| Instant::now() + Duration::from_secs(delay));
            s.problems.insert("connection", format!("{error:#}"));
            s.on_offline(if give_up { Link::Offline } else { Link::Connecting });
        }
        if give_up {
            return;
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        state.lock().retry_at = None;
    }
}

async fn resolve(address: &str) -> Result<SocketAddr> {
    let address = address.trim();
    if let Ok(a) = address.parse() {
        return Ok(a);
    }
    if let Ok(ip) = address.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        return Ok((ip, DEFAULT_PORT).into());
    }
    let full = if address.contains(':') { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") };
    let found: Vec<_> =
        tokio::net::lookup_host(&full).await.with_context(|| format!("cannot find \"{address}\""))?.collect();
    // The server listens on IPv4 unless configured otherwise.
    found.iter().find(|a| a.is_ipv4()).or(found.first()).copied().with_context(|| format!("cannot find \"{address}\""))
}

async fn session(state: &Shared) -> Result<()> {
    let (server, name, password, expected) = {
        let c = &state.lock().config;
        let server = c.server.trim().to_lowercase();
        (server.clone(), c.name.clone(), c.password.clone(), c.known_servers.get(&server).cloned())
    };
    if server.is_empty() || tidy_name(&name).is_empty() {
        bail!(Final("Enter your name and the server's address first.".into()));
    }
    let address = resolve(&server).await?;

    #[allow(deprecated)] // post-quantum key exchange would need a C toolchain
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let pinned = Arc::new(Pinned { expected, seen: Mutex::new(None), provider: provider.clone() });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(pinned.clone())
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    let mut transport = quinn::TransportConfig::default();
    transport
        // A dead connection is noticed, and replaced, after this long without a sign.
        .max_idle_timeout(Some(Duration::from_secs(8).try_into()?))
        // Often enough to keep ping and loss current while nobody talks.
        .keep_alive_interval(Some(Duration::from_secs(2)))
        .send_window(SEND_WINDOW)
        .datagram_send_buffer_size(16 * 1024);
    config.transport_config(Arc::new(transport));

    let local: SocketAddr = if address.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
    let mut endpoint = Endpoint::client(local)?;
    endpoint.set_default_client_config(config);
    let connecting = endpoint.connect(address, TLS_NAME)?;
    let connection = match connecting.await {
        Ok(c) => c,
        // The same limit as for a connection that went dead.
        Err(ConnectionError::TimedOut) => bail!("no answer from {server}"),
        Err(e) => {
            let seen = pinned.seen.lock().clone();
            if pinned.expected.is_some() && seen.is_some() && seen != pinned.expected {
                bail!(Final(IDENTITY_CHANGED.into()));
            }
            return Err(anyhow!(e).context(format!("connecting to {server}")));
        }
    };

    let (mut send, mut incoming) = connection.open_bi().await?;
    let identity = pinned.seen.lock().clone().context("the server did not identify itself")?;
    let machines = crate::machine::ids(&identity);
    send.write_all(&encode(&ToServer::Hello { version: VERSION, name, password, machines })).await?;
    let answer = tokio::time::timeout(Duration::from_secs(10), receive_answer(&mut incoming));
    let (welcome, can) = match answer.await?? {
        Some((w @ ToClient::Welcome { .. }, can)) => (w, can),
        Some((ToClient::Refused(reason), _)) if reason == FULL => bail!(reason),
        Some((ToClient::Refused(reason), _)) => bail!(Final(reason)),
        _ => bail!("unexpected greeting from {server}"),
    };

    let (outbox, queue) = tokio::sync::mpsc::unbounded_channel::<ToServer>();
    {
        let mut s = state.lock();
        let known = identity.clone();
        if pinned.expected.is_none() {
            s.notice(format!("First connection to {server}; its identity {}… is now remembered.", &identity[..16]));
            s.config.known_servers.insert(server, identity);
            s.save_config();
        }
        s.problems.remove("connection");
        s.voice_packet = if can.short_packets { codec::PACKET } else { codec::LONG_PACKET };
        s.on_online(welcome, can.modern, known, outbox, connection.clone());
    }

    tokio::select! {
        r = talk(queue, send) => r,
        r = async {
            while let Some(m) = receive::<ToClient>(&mut incoming, MAX_MESSAGE).await? {
                if let ToClient::Dismissed(why) = m {
                    bail!(Final(why));
                }
                state.lock().on_server_message(m);
            }
            anyhow::Ok(())
        } => r,
        r = voice(state, &connection) => r,
    }
}

pub const IDENTITY_CHANGED: &str = "This server's identity is not the one remembered from before. \
    Either it was reinstalled, or something is impersonating it. Ask whoever runs it before trusting the new identity.";

async fn talk(mut queue: UnboundedReceiver<ToServer>, mut send: SendStream) -> Result<()> {
    loop {
        let message = queue.recv().await.context("nothing more to say")?;
        send.write_all(&encode(&message)).await?;
    }
}

async fn voice(state: &Shared, connection: &Connection) -> Result<()> {
    loop {
        if let Some((from, voice)) = Voice::from_server(connection.read_datagram().await?) {
            state.lock().on_voice(from, voice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not needed for today's servers, but it must not wave anything through either.
    #[test]
    fn signatures_are_checked_in_both_versions() {
        use rustls::{ClientConnection, ServerConnection};
        #[allow(deprecated)] // as above
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let made = rcgen::generate_simple_self_signed([TLS_NAME.to_owned()]).unwrap();
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
            let server = rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(&[version])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![made.cert.der().clone()], key.into())
                .unwrap();
            let pinned = Pinned { expected: None, seen: Mutex::new(None), provider: provider.clone() };
            let client = rustls::ClientConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(&[version])
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(pinned))
                .with_no_client_auth();
            // A change on the way is noticed, too.
            for good in [true, false] {
                let name = ServerName::try_from(TLS_NAME).unwrap();
                let mut client = ClientConnection::new(Arc::new(client.clone()), name).unwrap();
                let mut server = ServerConnection::new(Arc::new(server.clone())).unwrap();
                let mut result = Ok(());
                while result.is_ok() && (client.is_handshaking() || server.is_handshaking()) {
                    let (mut there, mut back) = (Vec::new(), Vec::new());
                    client.write_tls(&mut there).unwrap();
                    server.read_tls(&mut &there[..]).unwrap();
                    server.process_new_packets().unwrap();
                    while server.wants_write() {
                        server.write_tls(&mut back).unwrap();
                    }
                    if !good {
                        let middle = back.len() / 2;
                        back[middle] ^= 1;
                    }
                    client.read_tls(&mut &back[..]).unwrap();
                    result = client.process_new_packets().map(drop);
                }
                assert_eq!(result.is_ok(), good, "{version:?}: {result:?}");
            }
        }
    }

    #[tokio::test]
    async fn everything_is_said_before_the_end() {
        let server = acre_dummy::imposter(Some(vec![]), vec![], Duration::from_secs(9)).unwrap();
        let connection = acre_dummy::endpoint().unwrap().connect(server, TLS_NAME).unwrap().await.unwrap();
        let (send, _receive) = connection.open_bi().await.unwrap();
        let (say, queue) = tokio::sync::mpsc::unbounded_channel();
        say.send(ToServer::Country(None)).unwrap();
        drop(say);
        assert!(talk(queue, send).await.unwrap_err().to_string().contains("nothing more"));
    }

    #[tokio::test]
    async fn addresses_in_all_forms() {
        let found = |a: &'static str| async move { resolve(a).await.map(|a| a.to_string()).unwrap_or_default() };
        assert_eq!(found(" 127.0.0.1 ").await, format!("127.0.0.1:{DEFAULT_PORT}"));
        assert_eq!(found("127.0.0.1:99").await, "127.0.0.1:99");
        assert_eq!(found("[::1]").await, format!("[::1]:{DEFAULT_PORT}"));
        assert_eq!(found("::1").await, format!("[::1]:{DEFAULT_PORT}"));
        assert_eq!(found("localhost").await, format!("127.0.0.1:{DEFAULT_PORT}"));
        assert_eq!(found("localhost:99").await, "127.0.0.1:99");
        assert_eq!(found("localhost:port").await, "");
    }
}
