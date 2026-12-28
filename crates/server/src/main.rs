use acre_server::{update_news, Config, Identity, Server};
use acre_update::{Source, Version};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::time::Duration;

/// usage: crate-server [folder holding server.toml and the server's identity]
#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::args_os().nth(1).map_or_else(|| PathBuf::from("."), PathBuf::from);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let config = Config::load_or_create(&dir)?;
    if config.password.is_empty() {
        println!("Warning: no password set; anyone who finds this server can join.");
    }
    if config.check_for_updates && !cfg!(debug_assertions) {
        std::thread::spawn(announce_updates);
    }
    println!("CRATE server {}", acre_update::CURRENT);
    let server = Server::bind(config, &Identity::load_or_create(&dir)?)?;
    println!("Listening on UDP {}", server.local_addr()?);
    server
        .serve(async {
            asked_to_stop().await;
            println!("Shutting down");
        })
        .await;
    Ok(())
}

/// By Ctrl+C, or by whatever runs it as a service.
async fn asked_to_stop() {
    #[cfg(unix)]
    let by_the_system = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut s) => s.recv().await,
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(windows)]
    let by_the_system = async {
        use tokio::signal::windows::{ctrl_break, ctrl_close};
        match (ctrl_break(), ctrl_close()) {
            (Ok(mut a), Ok(mut b)) => tokio::select! { r = a.recv() => r, r = b.recv() => r },
            _ => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = by_the_system => {}
    }
}

/// Once per version. Restarting would cut everybody off, so that is left to people.
fn announce_updates() {
    let mut known = Version::current();
    loop {
        if let Some(news) = update_news(&Source::default(), &mut known) {
            println!("{news}");
        }
        std::thread::sleep(Duration::from_secs(24 * 3600));
    }
}
