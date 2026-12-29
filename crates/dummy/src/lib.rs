//! An imitation client for tests: says whatever it is told to, and trusts any server.

use acre_proto::*;
use anyhow::{bail, Context, Result};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{crypto::CryptoProvider, DigitallySignedStruct, SignatureScheme};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Nothing here is worth protecting.
#[derive(Debug)]
struct Trusting(Arc<CryptoProvider>);

impl ServerCertVerifier for Trusting {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Where imitation clients connect from. Many can share one.
pub fn endpoint() -> Result<Endpoint> {
    endpoint_at(Ipv4Addr::UNSPECIFIED)
}

/// Any 127.x.x.x will do for a server on this computer, so that each client can have an
/// address of its own.
pub fn endpoint_at(address: Ipv4Addr) -> Result<Endpoint> {
    #[allow(deprecated)] // as in the client
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Trusting(provider)))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(2)));
    config.transport_config(Arc::new(transport));
    let mut endpoint = Endpoint::client((address, 0).into())?;
    endpoint.set_default_client_config(config);
    Ok(endpoint)
}

pub struct Dummy {
    pub id: u16,
    pub channels: Vec<Channel>,
    pub users: Vec<User>,
    pub rules: Rules,
    pub people: Vec<Person>,
    pub connection: Connection,
    pub send: SendStream,
    pub incoming: RecvStream,
}

impl Dummy {
    /// From a PC of their own.
    pub async fn join(from: &Endpoint, server: SocketAddr, name: &str, password: &str) -> Result<Self> {
        Self::join_from_pc(from, server, name, password, vec![machine(name)]).await
    }

    pub async fn join_from_pc(
        from: &Endpoint,
        server: SocketAddr,
        name: &str,
        password: &str,
        machines: Vec<MachineId>,
    ) -> Result<Self> {
        let connection = from.connect(server, TLS_NAME)?.await?;
        let (mut send, mut incoming) = connection.open_bi().await?;
        send.write_all(&greeting(name, password, machines)).await?;
        let answer = receive(&mut incoming, MAX_MESSAGE).await?.context("no answer")?;
        match answer {
            ToClient::Welcome { id, rules, channels, users, people, .. } => {
                Ok(Self { id, rules, channels, users, people, connection, send, incoming })
            }
            ToClient::Refused(reason) => bail!("refused: {reason}"),
            other => bail!("unexpected: {other:?}"),
        }
    }

    pub async fn say(&mut self, message: &ToServer) -> Result<()> {
        Ok(self.send.write_all(&encode(message)).await?)
    }

    /// Sends a file, as a client would.
    pub async fn put(&self, name: &str, data: &[u8]) -> Result<File> {
        self.put_as(name, data.len() as u64, data).await
    }

    /// With another size than it has.
    pub async fn put_as(&self, name: &str, size: u64, data: &[u8]) -> Result<File> {
        let (mut send, mut receive) = self.announce(name, size).await?;
        // The server may know before the end that it does not want it.
        let _ = send.write_all(data).await;
        let _ = send.finish();
        match acre_proto::receive(&mut receive, MAX_MESSAGE).await?.context("no answer")? {
            TransferAnswer::Done(file) => Ok(file),
            TransferAnswer::No(why) => bail!(why),
            other => bail!("unexpected: {other:?}"),
        }
    }

    /// Only says that one will come.
    pub async fn announce(&self, name: &str, size: u64) -> Result<(SendStream, RecvStream)> {
        let (mut send, mut receive) = self.connection.open_bi().await?;
        send.write_all(&encode(&Transfer::Put { name: name.into(), size })).await?;
        match acre_proto::receive(&mut receive, MAX_MESSAGE).await?.context("no answer")? {
            TransferAnswer::Go { .. } => Ok((send, receive)),
            TransferAnswer::No(why) => bail!(why),
            other => bail!("unexpected: {other:?}"),
        }
    }

    pub async fn get(&self, id: u64) -> Result<Vec<u8>> {
        let (mut send, mut receive) = self.connection.open_bi().await?;
        send.write_all(&encode(&Transfer::Get { id })).await?;
        match acre_proto::receive(&mut receive, MAX_MESSAGE).await?.context("no answer")? {
            TransferAnswer::Go { size } => {
                let data = receive.read_to_end(1 << 30).await?;
                anyhow::ensure!(data.len() as u64 == size, "incomplete");
                Ok(data)
            }
            TransferAnswer::No(why) => bail!(why),
            other => bail!("unexpected: {other:?}"),
        }
    }

    /// The next message, or `None` after some time without any.
    pub async fn hear(&mut self) -> Result<Option<ToClient>> {
        match tokio::time::timeout(Duration::from_millis(700), receive(&mut self.incoming, MAX_MESSAGE)).await {
            Err(_) => Ok(None),
            Ok(message) => Ok(Some(message?.context("the server is gone")?)),
        }
    }

    /// Reads until something matches; an error if it does not come.
    pub async fn wait<T>(&mut self, mut what: impl FnMut(&ToClient) -> Option<T>) -> Result<T> {
        while let Some(message) = self.hear().await? {
            if let Some(found) = what(&message) {
                return Ok(found);
            }
        }
        bail!("it never came")
    }
}

/// A server that answers a greeting with whatever it is given, or, without that, turns
/// everyone away. It hangs up after `lasting`. Must be called within a Tokio runtime.
pub fn imposter(answer: Option<Vec<u8>>, datagrams: Vec<bytes::Bytes>, lasting: Duration) -> Result<SocketAddr> {
    let made = rcgen::generate_simple_self_signed([TLS_NAME.to_owned()])?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    #[allow(deprecated)] // as in the client
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)?;
    let endpoint =
        Endpoint::server(quinn::ServerConfig::with_crypto(Arc::new(crypto)), (Ipv4Addr::LOCALHOST, 0).into())?;
    let address = endpoint.local_addr()?;
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let Some(answer) = &answer else {
                incoming.refuse();
                continue;
            };
            let Ok(connection) = incoming.await else { continue };
            let Ok((mut send, mut receive)) = connection.accept_bi().await else { continue };
            let _ = receive_hello(&mut receive).await;
            let _ = send.write_all(answer).await;
            datagrams.iter().for_each(|d| drop(connection.send_datagram(d.clone())));
            tokio::time::sleep(lasting).await;
            let _ = send.finish();
            connection.closed().await;
        }
    });
    Ok(address)
}

pub fn greeting(name: &str, password: &str, machines: Vec<MachineId>) -> Vec<u8> {
    encode(&ToServer::Hello { version: VERSION, name: name.into(), password: password.into(), machines }).to_vec()
}

/// Different for each name.
pub fn machine(name: &str) -> MachineId {
    MachineId(ring::digest::digest(&ring::digest::SHA256, name.as_bytes()).as_ref().try_into().unwrap())
}

/// A stand-in for GitHub on this computer: serves files by path, and returns its address.
pub fn site(files: BTreeMap<String, Vec<u8>>) -> String {
    changing_site(Arc::new(Mutex::new(files)))
}

/// Of which the files can be replaced.
pub fn changing_site(files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut request).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let path = request.split(' ').nth(1).unwrap();
            let files = files.lock().unwrap();
            let (status, body) = files.get(path).map_or(("404 Not Found", &b""[..]), |b| ("200 OK", b));
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&[head.as_bytes(), body].concat());
        }
    });
    format!("http://{address}")
}

/// Signs with a key made up on the spot. Returns the signature and the public key.
pub fn sign(text: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (sign, key) = signer();
    (sign(text), key)
}

/// The same for several texts.
pub fn signer() -> (impl Fn(&[u8]) -> Vec<u8>, Vec<u8>) {
    let document = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
    let public = key.public_key().as_ref().to_vec();
    (move |text: &[u8]| key.sign(text).as_ref().to_vec(), public)
}
