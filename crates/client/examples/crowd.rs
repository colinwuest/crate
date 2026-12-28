//! Fills a server with imitation players, to see how the client copes with a
//! crowd and to take the screenshots in the documentation.
//!
//! usage: cargo run --example crowd -- <server address> <password> [seconds]

use acre_proto::*;
use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{crypto::CryptoProvider, DigitallySignedStruct, SignatureScheme};
use std::sync::Arc;
use std::time::Duration;

struct Player {
    name: &'static str,
    /// Empty for a client that predates flags.
    country: &'static str,
    /// Hundredths of a percent.
    loss_out: u16,
    loss_in: Option<u16>,
    in_mission: bool,
    talking: bool,
}

const fn player(
    name: &'static str,
    country: &'static str,
    loss: (u16, Option<u16>),
    in_mission: bool,
    talking: bool,
) -> Player {
    Player { name, country, loss_out: loss.0, loss_in: loss.1, in_mission, talking }
}

const PLAYERS: [Player; 9] = [
    player("Alvarez", "ES", (0, Some(10)), true, false),
    player("Bennett", "US", (4, Some(0)), true, true),
    player("Dubois", "FR", (20, Some(130)), true, false),
    player("Eriksson", "SE", (0, Some(0)), true, false),
    player("Okafor", "NG", (0, Some(420)), true, true),
    player("Silva", "BR", (90, Some(810)), true, false),
    player("Tanaka", "JP", (0, Some(40)), true, false),
    player("Kowalski", "PL", (0, None), false, false),
    player("Murphy", "", (0, None), false, false),
];

/// The players carry nothing worth protecting, so any server will do.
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

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let address = args.get(1).context("which server?")?.parse()?;
    let password = args.get(2).cloned().unwrap_or_default();
    let seconds: u64 = args.get(3).map_or(Ok(60), |s| s.parse())?;

    #[allow(deprecated)] // as in the client
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Trusting(provider)))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
    )));

    let mut crowd = Vec::new();
    for p in &PLAYERS {
        let connection = endpoint.connect(address, TLS_NAME)?.await?;
        let (mut send, mut incoming) = connection.open_bi().await?;
        let hello = ToServer::Hello { version: VERSION, name: p.name.into(), password: password.clone() };
        let early = p.country.is_empty();
        send.write_all(&if early { encode(&hello) } else { encode_greeting(&hello) }).await?;
        let (welcome, _) = receive_greeting::<ToClient>(&mut incoming).await?.context("no answer")?;
        let ToClient::Welcome { channels, .. } = welcome else { anyhow::bail!("{welcome:?}") };
        if !early {
            send.write_all(&encode(&ToServer::Country(Country::new(p.country)))).await?;
            let quality = Quality { ping_ms: 35, loss_out: p.loss_out, loss_in: p.loss_in };
            send.write_all(&encode(&ToServer::Quality(quality))).await?;
        }
        if let Some(c) = channels.iter().find(|c| p.in_mission && c.name.contains("ACRE")) {
            send.write_all(&encode(&ToServer::Join { channel: c.id, password: String::new() })).await?;
            send.write_all(&encode(&ToServer::Status(Status { in_game: true, ..Status::default() }))).await?;
        }
        crowd.push((p, connection, send, incoming));
    }
    println!("{} players connected", crowd.len());

    // An Opus packet of silence every 20 ms counts as talking.
    let mut clock = tokio::time::interval(Duration::from_millis(20));
    for n in 0..seconds * 50 {
        clock.tick().await;
        for (_, connection, ..) in crowd.iter().filter(|(p, ..)| p.talking) {
            let voice = Voice { sequence: n as u16, last: false, opus: bytes::Bytes::from_static(&[0xfc, 0xff, 0xfe]) };
            let _ = connection.send_datagram(voice.to_server());
        }
    }
    endpoint.close(0u32.into(), b"");
    endpoint.wait_idle().await;
    Ok(())
}
