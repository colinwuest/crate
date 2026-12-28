use acre_server::{Config, Identity, Server};
use acre_update::{Source, Version, RELEASES};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::time::Duration;

/// usage: crate-server [folder holding server.toml and the server's identity]
#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::args_os().nth(1).map_or_else(|| PathBuf::from("."), PathBuf::from);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("server.toml");
    let config = if path.exists() {
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("in {}", path.display()))?
    } else {
        let config = Config::default();
        std::fs::write(&path, toml::to_string_pretty(&config)?)
            .with_context(|| format!("writing {}", path.display()))?;
        println!("Wrote a starter configuration to {}", path.display());
        config
    };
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
            let _ = tokio::signal::ctrl_c().await;
            println!("Shutting down");
        })
        .await;
    Ok(())
}

/// Once per version. Restarting would cut everybody off, so that is left to people.
fn announce_updates() {
    let mut known = Version::current();
    loop {
        match Source::default().newer(known) {
            Ok(Some(release)) => {
                println!("CRATE {} is available: {RELEASES}/latest", release.version);
                known = release.version().unwrap_or(known);
            }
            Ok(None) => {}
            Err(e) => println!("Could not look for updates: {e:#}"),
        }
        std::thread::sleep(Duration::from_secs(24 * 3600));
    }
}
