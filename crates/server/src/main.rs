use acre_server::update::{restart, restarted, title, Updater};
use acre_server::{update_news, Config, Identity, Server};
use acre_update::Version;
use anyhow::{bail, Context, Result};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tests cannot wait that long.
const DAY: Duration = Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 24 * 3600 });

const USAGE: &str = "usage: crate-server [folder]            runs the server
       crate-server --update [folder]   installs the latest version
       crate-server --check [folder]    says whether the configuration is right

The folder is where server.toml and the server's identity are; if not given, the current one.";

fn main() -> Result<ExitCode> {
    let (mut task, mut folder) = (None, None);
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Some(a @ ("--update" | "--check")) if task.is_none() => task = Some(a.to_owned()),
            Some(a) if a.starts_with('-') => bail!("{a} is not known.\n\n{USAGE}"),
            _ if folder.is_none() => folder = Some(PathBuf::from(argument)),
            _ => bail!("Only one folder is possible.\n\n{USAGE}"),
        }
    }
    let folder = folder.unwrap_or_else(|| PathBuf::from("."));
    match task.as_deref() {
        Some("--check") => {
            println!("{}", title(Version::current()));
            if folder.join("server.toml").exists() {
                Config::load_or_create(&folder)?;
            }
        }
        Some(_) => update(&folder)?,
        None => return run(&folder),
    }
    Ok(ExitCode::SUCCESS)
}

fn update(folder: &Path) -> Result<()> {
    let updater = Updater::new(folder)?.context("this is a development build")?;
    match updater.fetch(updater.current)? {
        None => println!("{} is the latest version.", title(updater.current)),
        Some((version, new)) => {
            updater.install(&new)?;
            println!("CRATE {version} is installed. Restart the server to use it.");
        }
    }
    Ok(())
}

fn run(folder: &Path) -> Result<ExitCode> {
    std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    let config = Config::load_or_create(folder)?;
    if config.password.is_empty() {
        println!("Warning: no password set; anyone who finds this server can join.");
    }
    let same = |p: &String| !p.is_empty() && *p == config.password;
    if same(&config.admin_password) || config.roles.iter().any(|r| same(&r.password)) {
        println!("Warning: a role has the same password as the server; everyone who can join can take it.");
    }
    println!("{}", title(Version::current()));
    let updater = Updater::new(folder)?.filter(|_| config.check_for_updates).map(Arc::new);
    let runtime = tokio::runtime::Runtime::new()?;
    let updated = runtime.block_on(serve(folder, config, updater.clone()))?;
    // Lets go of the port, too.
    runtime.shutdown_timeout(Duration::from_secs(2));
    match updater {
        Some(updater) if updated => restart(&updater.program),
        _ => Ok(ExitCode::SUCCESS),
    }
}

/// Whether it ended because there is a newer version to start.
async fn serve(folder: &Path, config: Config, updater: Option<Arc<Updater>>) -> Result<bool> {
    let automatic = config.automatic_updates;
    let identity = Identity::load_or_create(folder)?;
    let start = Instant::now();
    let server = loop {
        match Server::bind(config.clone(), &identity) {
            // The one before may need a moment to let go of the port.
            Err(_) if restarted() && start.elapsed() < Duration::from_secs(5) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            result => break result?,
        }
    };
    server.keep_in(folder)?;
    println!("Listening on UDP {}", server.local_addr()?);
    let watch = server.watch();
    let newer = async {
        match updater {
            Some(updater) if automatic => {
                updater.clean_up();
                updater.keep_up(watch).await;
            }
            Some(updater) => {
                std::thread::spawn(move || announce_updates(&updater));
                std::future::pending().await
            }
            None => std::future::pending().await,
        }
    };
    let stop = asked_to_stop()?;
    let mut updated = false;
    server
        .serve(async {
            tokio::select! {
                _ = stop => println!("Shutting down"),
                _ = newer => updated = true,
            }
        })
        .await;
    Ok(updated)
}

/// Completes on Ctrl+C, or when whatever runs it as a service wants it to end.
fn asked_to_stop() -> Result<impl Future<Output = ()>> {
    #[cfg(unix)]
    let mut end = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(windows)]
    let (mut end, mut close) = (tokio::signal::windows::ctrl_break()?, tokio::signal::windows::ctrl_close()?);
    Ok(async move {
        #[cfg(unix)]
        let close = std::future::pending::<()>();
        #[cfg(windows)]
        let close = close.recv();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = end.recv() => {}
            _ = close => {}
        }
    })
}

/// Once per version, for those who prefer to update by hand.
fn announce_updates(updater: &Updater) {
    let mut known = updater.current;
    loop {
        update_news(&updater.source, &mut known).iter().for_each(|news| println!("{news}"));
        std::thread::sleep(DAY);
    }
}
