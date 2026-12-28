//! The connection to the voice server.

use crate::state::{Link, Shared};
use acre_proto::*;
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use quinn::{ClientConfig, Connection, Endpoint};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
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
        .datagram_send_buffer_size(16 * 1024);
    config.transport_config(Arc::new(transport));

    let local: SocketAddr = if address.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
    let mut endpoint = Endpoint::client(local)?;
    endpoint.set_default_client_config(config);
    let connecting = endpoint.connect(address, TLS_NAME)?;
    let connection = match tokio::time::timeout(Duration::from_secs(10), connecting).await {
        Err(_) => bail!("no answer from {server}"),
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            let seen = pinned.seen.lock().clone();
            if pinned.expected.is_some() && seen.is_some() && seen != pinned.expected {
                bail!(Final(IDENTITY_CHANGED.into()));
            }
            return Err(anyhow!(e).context(format!("connecting to {server}")));
        }
    };

    let (mut send, mut incoming) = connection.open_bi().await?;
    send.write_all(&encode_greeting(&ToServer::Hello { version: VERSION, name, password })).await?;
    let (welcome, level) =
        match tokio::time::timeout(Duration::from_secs(10), receive_greeting::<ToClient>(&mut incoming, MAX_MESSAGE))
            .await??
        {
            Some((w @ ToClient::Welcome { .. }, level)) => (w, level),
            Some((ToClient::Refused(reason), _)) if reason == FULL => bail!(reason),
            Some((ToClient::Refused(reason), _)) => bail!(Final(reason)),
            _ => bail!("unexpected greeting from {server}"),
        };

    let (outbox, mut queue) = tokio::sync::mpsc::unbounded_channel::<ToServer>();
    {
        let mut s = state.lock();
        if pinned.expected.is_none() {
            if let Some(f) = pinned.seen.lock().clone() {
                s.notice(format!("First connection to {server}; its identity {}… is now remembered.", &f[..16]));
                s.config.known_servers.insert(server, f);
                s.save_config();
            }
        }
        s.problems.remove("connection");
        s.on_online(welcome, level, outbox, connection.clone());
    }

    tokio::select! {
        r = async {
            while let Some(m) = queue.recv().await {
                send.write_all(&encode(&m)).await?;
            }
            anyhow::Ok(())
        } => r,
        r = async {
            while let Some(m) = receive::<ToClient>(&mut incoming, MAX_MESSAGE).await? {
                state.lock().on_server_message(m);
            }
            anyhow::Ok(())
        } => r,
        r = voice(state, &connection) => r,
    }
}

pub const IDENTITY_CHANGED: &str = "This server's identity is not the one remembered from before. \
    Either it was reinstalled, or something is impersonating it. Ask whoever runs it before trusting the new identity.";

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
