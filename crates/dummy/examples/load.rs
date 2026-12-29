//! Fills a server on this computer with imitation players and measures how well voices
//! get through.
//!
//! usage: load <server address> <password> [players] [talking at once] [seconds]

use acre_dummy::{endpoint_at, Dummy};
use acre_proto::*;
use anyhow::{Context, Result};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Barrier;

/// Size of a packet at 96 kbit/s.
const PACKET: usize = 120;

#[derive(Default)]
struct Tally {
    refused: AtomicU64,
    gone: AtomicU64,
    sent: AtomicU64,
    messages: AtomicU64,
    /// Bits received, with the headers of UDP and IPv4.
    bits: AtomicU64,
    /// Microseconds from mouth to ear.
    delays: Mutex<Vec<u32>>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let server: SocketAddr = args.first().context("which server?")?.parse()?;
    let password = args.get(1).context("which password?")?.clone();
    let number = |i: usize, or: usize| args.get(i).map_or(Ok(or), |a| a.parse());
    let (players, talkers, seconds) = (number(2, 120)?, number(3, 10)?, number(4, 10)?);

    let tally = Arc::new(Tally::default());
    let inside = Arc::new(Barrier::new(players + 1));
    let start = Instant::now();
    let tasks: Vec<_> = (0..players)
        .map(|n| {
            let (tally, password, inside) = (tally.clone(), password.clone(), inside.clone());
            tokio::spawn(async move {
                let from = endpoint_at(Ipv4Addr::new(127, 0, 1, n as u8 + 1))?;
                let player = loop {
                    match Dummy::join(&from, server, &format!("Player {n}"), &password).await {
                        Ok(player) => break player,
                        // As the client does.
                        Err(_) => tally.refused.fetch_add(1, Relaxed),
                    };
                    tokio::time::sleep(Duration::from_secs(1)).await;
                };
                inside.wait().await;
                if play(player, n, n < talkers, seconds, start, &tally).await.is_err() {
                    tally.gone.fetch_add(1, Relaxed);
                }
                anyhow::Ok(())
            })
        })
        .collect();
    inside.wait().await;
    println!(
        "{players} players in after {:.1} s, {} refusals",
        start.elapsed().as_secs_f32(),
        tally.refused.load(Relaxed)
    );
    for task in tasks {
        task.await??;
    }

    let mut delays = std::mem::take(&mut *tally.delays.lock().unwrap());
    delays.sort_unstable();
    let expected = tally.sent.load(Relaxed) * (players as u64 - 1);
    let share = |p: f64| delays.get(((delays.len() as f64 * p) as usize).min(delays.len().max(1) - 1)).copied();
    let ms = |p| share(p).unwrap_or(0) as f32 / 1000.0;
    println!(
        "{talkers} talking: {:.3} % lost, delay {:.2} ms median, {:.2} ms at 99 %, {:.2} ms at 99.9 %, {:.1} ms at worst",
        (expected as f64 - delays.len() as f64) / expected.max(1) as f64 * 100.0,
        ms(0.5),
        ms(0.99),
        ms(0.999),
        ms(1.0)
    );
    let messages = tally.messages.load(Relaxed) as f64 / (players * seconds) as f64;
    let rate = tally.bits.load(Relaxed) as f64 / (players * seconds) as f64 / 1000.0;
    println!("{rate:.0} kbit/s to each player");
    println!("{messages:.0} messages per player and second, {} players thrown out", tally.gone.load(Relaxed));
    Ok(())
}

async fn play(player: Dummy, n: usize, talks: bool, seconds: usize, clock: Instant, tally: &Tally) -> Result<()> {
    let Dummy { connection, mut send, mut incoming, .. } = player;
    send.write_all(&encode(&ToServer::Join { channel: 1, password: String::new() })).await?;
    // Everyone has arrived in the channel by then.
    let start = tokio::time::Instant::now() + Duration::from_secs(2);
    let end = start + Duration::from_secs(seconds as u64);
    let line = connection.clone();
    let received = || {
        let udp = line.stats().udp_rx;
        (udp.bytes + 28 * udp.datagrams) * 8
    };
    let before = received();

    let hear = async {
        let mut delays = Vec::new();
        while let Ok(packet) =
            tokio::time::timeout_at(end + Duration::from_millis(500), connection.read_datagram()).await
        {
            let (_, voice) = Voice::from_server(packet?).context("not a voice")?;
            let said = u64::from_le_bytes(voice.opus[..8].try_into()?);
            delays.push((clock.elapsed().as_micros() as u64 - said) as u32);
        }
        tally.delays.lock().unwrap().append(&mut delays);
        anyhow::Ok(())
    };
    let talk = async {
        // Nobody starts at the same moment.
        tokio::time::sleep_until(start + Duration::from_micros(n as u64 * 7919 % 10_000)).await;
        let mut ticks = tokio::time::interval(Duration::from_millis(10));
        for sequence in 0..if talks { seconds * 100 } else { 0 } {
            ticks.tick().await;
            let mut opus = vec![0; PACKET];
            opus[..8].copy_from_slice(&(clock.elapsed().as_micros() as u64).to_le_bytes());
            connection
                .send_datagram(Voice { sequence: sequence as u16, last: false, opus: opus.into() }.to_server())?;
            tally.sent.fetch_add(1, Relaxed);
        }
        anyhow::Ok(())
    };
    let report = async {
        // The client tells its connection's quality when that changes, here every second.
        for i in 0..seconds {
            tokio::time::sleep_until(start + Duration::from_micros((i * 1_000_000 + n * 7919 % 1_000_000) as u64))
                .await;
            let quality = Quality { ping_ms: 20 + (i % 9) as u16, loss_out: 0, loss_in: Some(0) };
            send.write_all(&encode(&ToServer::Quality(quality))).await?;
        }
        anyhow::Ok(())
    };
    let read = async {
        while let Ok(message) = tokio::time::timeout_at(end, receive::<ToClient>(&mut incoming, MAX_MESSAGE)).await {
            message?.context("the server is gone")?;
            tally.messages.fetch_add(1, Relaxed);
        }
        anyhow::Ok(())
    };
    tokio::try_join!(hear, talk, report, read)?;
    tally.bits.fetch_add(received() - before, Relaxed);
    Ok(())
}
