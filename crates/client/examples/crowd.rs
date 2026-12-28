//! Fills a server with imitation players, to see how the client copes with a
//! crowd and to take the screenshots in the documentation.
//!
//! usage: cargo run --example crowd -- <server address> <password> [seconds]

use acre_dummy::{endpoint, Dummy};
use acre_proto::*;
use anyhow::{Context, Result};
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

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let address = args.get(1).context("which server?")?.parse()?;
    let password = args.get(2).cloned().unwrap_or_default();
    let seconds: u64 = args.get(3).map_or(Ok(60), |s| s.parse())?;

    let endpoint = endpoint()?;
    let mut crowd = Vec::new();
    for p in &PLAYERS {
        let level = if p.country.is_empty() { 0 } else { EXTRAS };
        let mut dummy = Dummy::join(&endpoint, address, p.name, &password, level).await?;
        if level > 0 {
            dummy.say(&ToServer::Country(Country::new(p.country))).await?;
            let quality = Quality { ping_ms: 35, loss_out: p.loss_out, loss_in: p.loss_in };
            dummy.say(&ToServer::Quality(quality)).await?;
        }
        if let Some(channel) = dummy.channels.iter().find(|c| p.in_mission && c.name.contains("ACRE")).map(|c| c.id) {
            dummy.say(&ToServer::Join { channel, password: String::new() }).await?;
            dummy.say(&ToServer::Status(Status { in_game: true, ..Status::default() })).await?;
        }
        crowd.push((p, dummy));
    }
    println!("{} players connected", crowd.len());

    // An Opus packet of silence every 20 ms counts as talking.
    let mut clock = tokio::time::interval(Duration::from_millis(20));
    for n in 0..seconds * 50 {
        clock.tick().await;
        for (_, dummy) in crowd.iter().filter(|(p, _)| p.talking) {
            let voice = Voice { sequence: n as u16, last: false, opus: bytes::Bytes::from_static(&[0xfc, 0xff, 0xfe]) };
            let _ = dummy.connection.send_datagram(voice.to_server());
        }
    }
    endpoint.close(0u32.into(), b"");
    endpoint.wait_idle().await;
    Ok(())
}
