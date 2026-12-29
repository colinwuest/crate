#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use acre_client::config::Config;
use acre_client::net::Network;
use acre_client::state::State;
use acre_client::window::{self, App};
use acre_client::{audio, console, gui, install, keys, pipe, setup, update};
use acre_update::Source;
use std::process::ExitCode;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;

fn main() -> tauri::Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let given = |name: &str| args.iter().any(|a| a == name);
    let program = std::env::current_exe().unwrap_or_default();
    if given("--uninstall") {
        return Ok(setup::uninstall(install::Places::usual(), given("--quiet")));
    }
    if given("--test-voice") {
        return Ok(console::main());
    }
    if !given("--quiet") && !gui::possible() {
        install::missing_webview();
        return Ok(ExitCode::FAILURE);
    }
    if install::is_setup(&program) {
        return setup::install(program, given("--quiet"));
    }
    // Restarted for an update: the one before is still saying goodbye.
    if let Some(before) = args.iter().skip_while(|a| *a != "--after").nth(1).and_then(|p| p.parse().ok()) {
        install::wait_for(before, Duration::from_secs(10));
    } else if install::show_running(&program) {
        // Only one can have the connection to Arma.
        return Ok(ExitCode::SUCCESS);
    }

    let path = Config::prepare_folder().join("config.toml");
    let (config, trouble) = Config::load(&path);
    let connect = (config.connect_on_start || given("--connect")) && !config.server.is_empty();
    // One attempt only: if the new version cannot start, there must be no loop.
    let mut update_trouble = None;
    let releases = Source::usual().unwrap_or_default();
    if config.automatic_updates && releases.is_some() && !given("--after") {
        match update::apply_and_restart(&program, connect) {
            Ok(true) => return Ok(ExitCode::SUCCESS),
            Ok(false) => {}
            Err(e) => update_trouble = Some(format!("The update could not be installed: {e:#}")),
        }
    }
    if let Err(e) = install::Places::usual().and_then(|p| install::refresh(&p, &program)) {
        eprintln!("{e:#}");
    }
    let mut state = State::new(config, Some(path));
    trouble.into_iter().chain(update_trouble).for_each(|t| state.warn(t));
    let state = state.shared();
    audio::start(state.clone());
    keys::start(state.clone());
    pipe::start(state.clone(), pipe::Names::default(), Arc::new(AtomicBool::new(false)));
    let mut network = Network::new(state.clone()).expect("starting the network");
    if connect {
        network.connect();
    }
    let update = update::start(state.clone(), program.clone(), releases);
    let options = window::options(state.lock().config.window);
    let app = App::new(program, state, network, update);
    gui::show(Box::new(app), options, |_| {}).map(|()| ExitCode::SUCCESS)
}
