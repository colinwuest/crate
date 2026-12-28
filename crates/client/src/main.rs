#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use acre_client::config::{Activation, Config};
use acre_client::country::{self, Shown};
use acre_client::net::{Network, IDENTITY_CHANGED};
use acre_client::state::{Link, Shared, State};
use acre_client::stats::Report;
use acre_client::update::{self, Progress};
use acre_client::{audio, console, install, keys, pipe};
use acre_proto::{Channel, Country, Grade, Person, Quality, User};
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc};
use std::time::{Duration, Instant};

const GREEN: Color32 = Color32::from_rgb(96, 200, 110);
const YELLOW: Color32 = Color32::from_rgb(222, 178, 32);
const RED: Color32 = Color32::from_rgb(230, 100, 90);

mod setup;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let given = |name: &str| args.iter().any(|a| a == name);
    let program = std::env::current_exe().unwrap_or_default();
    if given("--uninstall") {
        return setup::uninstall(given("--quiet"));
    }
    if given("--test-voice") {
        std::process::exit(i32::from(console::main().is_err()));
    }
    if install::is_setup(&program) {
        return setup::install(program, given("--quiet"));
    }
    // Restarted for an update: the one before is still saying goodbye.
    if let Some(before) = args.iter().skip_while(|a| *a != "--after").nth(1).and_then(|p| p.parse().ok()) {
        install::wait_for(before, Duration::from_secs(10));
    }

    let path = Config::prepare_folder().join("config.toml");
    let (config, trouble) = Config::load(&path);
    let connect = (config.connect_on_start || given("--connect")) && !config.server.is_empty();
    // One attempt only: if the new version cannot start, there must be no loop.
    let mut update_trouble = None;
    if config.automatic_updates && !cfg!(debug_assertions) && !given("--after") {
        match update::apply(&program)
            .and_then(|new| if new { restart(&program, connect).map(|()| true) } else { Ok(false) })
        {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) => update_trouble = Some(format!("The update could not be installed: {e:#}")),
        }
    }
    if let Err(e) = install::Places::usual().and_then(|p| install::refresh(&p, &program)) {
        eprintln!("{e:#}");
    }
    let mut state = State::new(config, Some(path));
    if let Some(t) = trouble {
        state.notice(t);
    }
    if let Some(t) = update_trouble {
        state.notice(t);
    }
    let state = state.shared();
    audio::start(state.clone());
    keys::start(state.clone());
    pipe::start(state.clone(), pipe::Names::default(), Arc::new(AtomicBool::new(false)));
    let mut network = Network::new(state.clone()).expect("starting the network");
    if connect {
        network.connect();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(setup::icon())
            .with_inner_size([420.0, 620.0])
            .with_min_inner_size([340.0, 420.0]),
        ..Default::default()
    };
    let app = App {
        update: update::start(state.clone()),
        program,
        state,
        network,
        settings_open: false,
        choosing: None,
        password_for: None,
        devices: Default::default(),
        flags: None,
    };
    eframe::run_native("CRATE", options, Box::new(|_| Ok(Box::new(app))))
}

/// Starts the program anew. This one has to end right after.
fn restart(program: &Path, connect: bool) -> anyhow::Result<()> {
    let me = std::process::id().to_string();
    let mut args = vec!["--after", &me];
    args.extend(connect.then_some("--connect"));
    install::start(program, &args)
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Talk,
    MuteMicrophone,
    MuteSound,
}

struct App {
    program: PathBuf,
    update: update::Status,
    state: Shared,
    network: Network,
    settings_open: bool,
    choosing: Option<Key>,
    password_for: Option<(Channel, String)>,
    /// Microphones, speakers.
    devices: [Vec<(String, String)>; 2],
    flags: Option<egui::TextureHandle>,
}

/// Somebody in the list, and whether they are talking.
struct Row {
    user: User,
    talking: bool,
    person: Option<Person>,
}

/// Copied out of the shared state so that drawing never holds up the audio.
struct View {
    offline: bool,
    online: Option<(u16, String, Vec<Channel>, Vec<Row>)>,
    microphone_muted: bool,
    sound_muted: bool,
    transmitting: bool,
    level: f32,
    speech: f32,
    in_game: bool,
    mod_version: Option<&'static str>,
    speaking_as: Option<acre_core::Speaking>,
    report: Option<Report>,
    /// Seconds until the next attempt, if waiting.
    retry_in: Option<u64>,
    drops: u32,
    problems: Vec<(&'static str, String)>,
    notices: Vec<String>,
}

impl App {
    fn view(&self) -> (Config, View) {
        let s = self.state.lock();
        let online = s.online().map(|o| {
            let users = o
                .users
                .values()
                .map(|u| Row { user: u.clone(), talking: s.is_talking(u.id), person: o.person(u.id).copied() })
                .collect();
            (o.id, o.server.clone(), o.channels.clone(), users)
        });
        let view = View {
            offline: matches!(s.link, Link::Offline),
            online,
            microphone_muted: s.microphone_muted,
            sound_muted: s.sound_muted,
            transmitting: s.transmitting,
            level: s.input_level,
            speech: s.input_speech,
            in_game: s.engine.game_connected(),
            mod_version: s.engine.mod_version(),
            speaking_as: s.engine.speaking_as(),
            report: s.online().map(|o| o.report()),
            retry_in: s.retry_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs() + 1),
            drops: s.drops,
            problems: s.problems.iter().map(|(k, v)| (*k, v.clone())).collect(),
            notices: s.notices.iter().rev().take(50).rev().cloned().collect(),
        };
        (s.config.clone(), view)
    }

    fn connection(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        ui.add_space(6.0);
        if let Some((_, server, ..)) = &v.online {
            ui.horizontal(|ui| {
                ui.heading(server);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Disconnect").clicked() {
                        self.network.disconnect();
                    }
                });
            });
            if let Some(r) = v.report {
                statistics(ui, &r, v.drops);
            }
        } else if v.offline {
            egui::Grid::new("login").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                let field = |ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str, hide: bool| {
                    let l = ui.label(label);
                    ui.add(
                        egui::TextEdit::singleline(text).hint_text(hint).password(hide).desired_width(f32::INFINITY),
                    )
                    .labelled_by(l.id);
                    ui.end_row();
                };
                field(ui, "Your name", &mut c.name, "", false);
                field(ui, "Server", &mut c.server, "voice.example.org", false);
                field(ui, "Password", &mut c.password, "", true);
            });
            ui.horizontal(|ui| {
                let ready = !c.name.trim().is_empty() && !c.server.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Connect")).clicked() {
                    self.store(c);
                    self.network.connect();
                }
                ui.checkbox(&mut c.connect_on_start, "Connect when started");
            });
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(match (v.retry_in, v.drops) {
                    (Some(s), 1..) => format!("Connection lost. Reconnecting in {s} s…"),
                    (Some(s), 0) => format!("No connection yet. Trying again in {s} s…"),
                    (None, 1..) => format!("Reconnecting to {}…", c.server),
                    (None, 0) => format!("Connecting to {}…", c.server),
                });
                if v.retry_in.is_some() && ui.button("Now").clicked() {
                    self.network.connect();
                }
                if ui.button("Cancel").clicked() {
                    self.network.disconnect();
                }
            });
        }
        let update = self.update.lock().clone();
        if let Progress::Ready(version) = update {
            ui.horizontal(|ui| {
                ui.colored_label(GREEN, format!("CRATE {version} is ready"));
                let button = ui.add_enabled(!v.in_game, egui::Button::new("Restart now"));
                let button = button.on_hover_text("Otherwise it is installed at the next start");
                if button.on_disabled_hover_text("Not while Arma is connected").clicked() {
                    self.store(c);
                    match update::apply(&self.program).and_then(|_| restart(&self.program, !v.offline)) {
                        Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => *self.update.lock() = Progress::Failed(format!("{e:#}")),
                    }
                }
            });
        }
        for (area, problem) in &v.problems {
            ui.colored_label(RED, format!("{}{}: {problem}", area[..1].to_uppercase(), &area[1..]));
            if problem == IDENTITY_CHANGED && ui.button("Trust the new identity").clicked() {
                self.state.lock().config.known_servers.remove(&c.server.trim().to_lowercase());
                self.network.connect();
            }
        }
        ui.add_space(4.0);
    }

    fn channels(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        let Some((me, _, channels, users)) = &v.online else { return };
        let here = users.iter().find(|r| r.user.id == *me).map(|r| r.user.channel);
        for channel in channels {
            let name = format!("{}{}", channel.name, if channel.locked { " (password)" } else { "" });
            let row = ui
                .selectable_label(here == Some(channel.id), RichText::new(name).strong())
                .on_hover_text("Double-click to join");
            if row.double_clicked() && here != Some(channel.id) {
                if channel.locked {
                    self.password_for = Some((channel.clone(), String::new()));
                } else {
                    self.state.lock().join(channel.id, String::new());
                }
            }
            let mut people: Vec<_> = users.iter().filter(|r| r.user.channel == channel.id).collect();
            people.sort_by_key(|r| r.user.name.to_lowercase());
            for Row { user, talking, person } in people {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    let color = if *talking { GREEN } else { ui.visuals().weak_text_color() };
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), if *talking { 5.0 } else { 3.0 }, color);
                    if let Some(country) = person.and_then(|p| p.country) {
                        self.flag(ui, country);
                    }
                    let mut name = RichText::new(&user.name);
                    if user.id == *me {
                        name = name.strong();
                    }
                    let label = ui.add(egui::Label::new(name).selectable(false).sense(egui::Sense::click()));
                    if user.id != *me {
                        label.on_hover_text("Right-click for volume").context_menu(|ui| {
                            let mut volume = c.people.get(&user.name).copied().unwrap_or(1.0);
                            ui.label(format!("Volume of {}", user.name));
                            if ui.add(percent(&mut volume, 3.0)).changed() {
                                c.people.insert(user.name.clone(), volume);
                            }
                            if ui.button("Reset").clicked() {
                                c.people.remove(&user.name);
                                ui.close();
                            }
                        });
                    }
                    if let Some(quality) = person.and_then(|p| p.quality) {
                        signal(ui, &quality);
                    }
                    if c.people.get(&user.name) == Some(&0.0) {
                        ui.weak("silenced by you");
                    }
                    if user.status.in_game {
                        ui.weak("in game");
                    }
                    if user.status.sound_muted {
                        ui.weak("sound off");
                    } else if user.status.microphone_muted {
                        ui.weak("mic off");
                    }
                });
            }
        }
    }

    fn flag(&mut self, ui: &mut egui::Ui, country: Country) {
        let Some((i, name)) = country::find(country) else { return };
        let sheet = self.flags.get_or_insert_with(|| {
            let (size, pixels) = country::sheet().expect("built in");
            ui.ctx().load_texture(
                "flags",
                egui::ColorImage::from_rgba_unmultiplied(size, &pixels),
                egui::TextureOptions::LINEAR,
            )
        });
        let [w, h] = country::FLAG.map(|v| v as f32);
        // Half a pixel inside, so that the neighbours do not shine through.
        let corner = egui::vec2((i % country::COLUMNS) as f32 * w, (i / country::COLUMNS) as f32 * h);
        let part = egui::Rect::from_min_size(corner.to_pos2(), egui::vec2(w, h)).shrink(0.5);
        let all = sheet.resolution_vec2();
        let uv = egui::Rect::from_min_max((part.min.to_vec2() / all).to_pos2(), (part.max.to_vec2() / all).to_pos2());
        let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 12.0), egui::Sense::hover());
        ui.painter().image(sheet.id(), rect, uv, Color32::WHITE);
        // White flags need an edge on a white window.
        ui.painter().rect_stroke(
            rect,
            1.0,
            egui::Stroke::new(1.0, Color32::from_black_alpha(50)),
            egui::StrokeKind::Inside,
        );
        response.on_hover_text(name);
    }

    fn controls(&mut self, ui: &mut egui::Ui, c: &Config, v: &View) {
        ui.add_space(6.0);
        if c.activation == Activation::PushToTalk && c.talk_key.is_none() {
            ui.colored_label(RED, "No push-to-talk key yet: choose one in Settings.");
        }
        ui.horizontal(|ui| {
            let (mut mic, mut sound) = (v.microphone_muted, v.sound_muted);
            let a = ui.toggle_value(&mut mic, if v.microphone_muted { "Mic is off" } else { "Mute mic" }).changed();
            let b = ui.toggle_value(&mut sound, if v.sound_muted { "Sound is off" } else { "Mute sound" }).changed();
            if a || b {
                self.state.lock().set_muted(mic, sound);
            }
            if ui.button("Settings").clicked() {
                self.settings_open = !self.settings_open;
                self.devices = [audio::devices(true), audio::devices(false)];
            }
        });
        ui.horizontal(|ui| {
            use acre_core::Speaking::*;
            let (color, text) = match (v.transmitting, v.speaking_as) {
                (true, Some(Radio)) => (GREEN, "Talking on the radio"),
                (true, Some(Intercom)) => (GREEN, "Talking on the intercom"),
                (true, Some(Zeus | God)) => (GREEN, "Talking as Zeus"),
                (true, _) => (GREEN, "Talking"),
                _ => (ui.visuals().weak_text_color(), "Not talking"),
            };
            ui.colored_label(color, text);
            ui.separator();
            if v.in_game {
                ui.colored_label(GREEN, "Arma connected");
                if let Some(version) = v.mod_version {
                    ui.weak(format!("ACRE2 {version}"));
                }
            } else {
                ui.weak("Waiting for Arma");
            }
        });
        egui::ScrollArea::vertical().max_height(72.0).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
            v.notices.iter().for_each(|n| {
                ui.weak(n);
            });
        });
        ui.add_space(4.0);
    }

    fn settings(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            for (i, (label, choice)) in
                [("Microphone", &mut c.microphone), ("Speakers", &mut c.speakers)].into_iter().enumerate()
            {
                ui.label(label);
                let name = |id: &Option<String>| match id {
                    None => "Windows default".to_owned(),
                    Some(id) => self.devices[i]
                        .iter()
                        .find(|d| d.0 == *id)
                        .map_or("Unplugged (using default)".into(), |d| d.1.clone()),
                };
                egui::ComboBox::from_id_salt(label).width(230.0).truncate().selected_text(name(choice)).show_ui(
                    ui,
                    |ui| {
                        ui.selectable_value(choice, None, "Windows default");
                        for (id, name) in &self.devices[i] {
                            ui.selectable_value(choice, Some(id.clone()), name);
                        }
                    },
                );
                ui.end_row();
            }
            ui.label("Voice volume");
            ui.add(percent(&mut c.volume, 2.0));
            ui.end_row();
            ui.label("Mic volume");
            ui.checkbox(&mut c.automatic_gain, "Automatic")
                .on_hover_text("Brings your voice to the same loudness as everyone else's");
            ui.end_row();
            if !c.automatic_gain {
                ui.label("");
                ui.add(percent(&mut c.microphone_gain, 4.0));
                ui.end_row();
            }
            ui.label("Mic level");
            let db = 20.0 * v.level.max(1e-5).log10();
            ui.add(egui::ProgressBar::new(((db + 60.0) / 60.0).clamp(0.0, 1.0)).desired_width(200.0));
            ui.end_row();
            ui.label("Noise");
            ui.checkbox(&mut c.noise_suppression, "Remove background noise");
            ui.end_row();
            ui.label("Activation");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut c.activation, Activation::PushToTalk, "Push to talk");
                ui.selectable_value(&mut c.activation, Activation::Voice, "Voice activation");
            });
            ui.end_row();
            if c.activation == Activation::Voice {
                ui.label("Sensitivity");
                ui.horizontal(|ui| {
                    let mut ease = 1.0 - c.voice_threshold;
                    ui.add(egui::Slider::new(&mut ease, 0.02..=0.95).show_value(false));
                    c.voice_threshold = 1.0 - ease;
                    if v.speech >= c.voice_threshold {
                        ui.colored_label(GREEN, "Hears speech");
                    }
                });
                ui.end_row();
            }
            for (label, key) in [
                ("Push-to-talk key", Key::Talk),
                ("Mute mic key", Key::MuteMicrophone),
                ("Mute sound key", Key::MuteSound),
            ] {
                let slot = match key {
                    Key::Talk => &mut c.talk_key,
                    Key::MuteMicrophone => &mut c.mute_microphone_key,
                    Key::MuteSound => &mut c.mute_sound_key,
                };
                ui.label(label);
                ui.horizontal(|ui| {
                    if self.choosing == Some(key) {
                        ui.label("Press a key, or Esc to cancel");
                        if let Some(k) = keys::any_down() {
                            const ESCAPE: u16 = 0x1b;
                            if k != ESCAPE {
                                *slot = Some(k);
                            }
                            self.choosing = None;
                        }
                    } else {
                        if ui.button(slot.map_or("Choose…".to_owned(), keys::name)).clicked() {
                            self.choosing = Some(key);
                        }
                        if slot.is_some() && ui.button("Clear").clicked() {
                            *slot = None;
                        }
                    }
                });
                ui.end_row();
            }
            ui.label("Flag");
            ui.horizontal(|ui| {
                if let Some(country) = c.country.country() {
                    self.flag(ui, country);
                }
                let named = |country: Option<Country>| country.and_then(country::find).map_or("not set", |f| f.1);
                let windows = format!("As in Windows ({})", named(country::region()));
                let text = match &c.country {
                    Shown::Windows => windows.clone(),
                    Shown::Nothing => "None".into(),
                    chosen => named(chosen.country()).into(),
                };
                egui::ComboBox::from_id_salt("flag").width(210.0).truncate().selected_text(text).show_ui(ui, |ui| {
                    ui.selectable_value(&mut c.country, Shown::Windows, windows);
                    ui.selectable_value(&mut c.country, Shown::Nothing, "None");
                    for (code, name) in country::all() {
                        ui.selectable_value(&mut c.country, Shown::Chosen(code.into()), name);
                    }
                });
            });
            ui.end_row();
            ui.label("In game");
            ui.checkbox(&mut c.follow_game, "Move to the ACRE channel when Arma connects");
            ui.end_row();
            ui.label("Updates");
            ui.checkbox(&mut c.automatic_updates, "Install automatically")
                .on_hover_text("Asks GitHub for new versions every few hours. Never restarts by itself");
            ui.end_row();
            ui.label("");
            let version = format!("CRATE {}", acre_update::CURRENT);
            match &*self.update.lock() {
                Progress::Latest => ui.weak(format!("{version}, the latest version")),
                Progress::Downloading(new) => ui.weak(format!("{version}. Downloading {new}…")),
                Progress::Ready(new) => ui.weak(format!("{version}. {new} is ready")),
                Progress::Failed(e) => ui.weak(format!("{version}. No update: {e}")),
                Progress::Unknown => ui.weak(version),
            };
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.weak("Direct speech in game uses the push-to-talk key above. Radio keys are set in Arma, as before.");
    }

    /// Writes back edits, leaving alone what the game or network may have changed meanwhile.
    fn store(&self, edited: &Config) {
        let mut s = self.state.lock();
        let mut new = edited.clone();
        new.known_servers = s.config.known_servers.clone();
        new.set_acre(&s.engine.settings);
        if new != s.config {
            s.config = new;
            s.save_config();
        }
    }
}

/// Bars as on a phone, so that it does not take telling colours apart.
fn signal(ui: &mut egui::Ui, q: &Quality) {
    let (bars, color, word) = match q.grade() {
        Grade::Good => (3, GREEN, "Good connection"),
        Grade::Fair => (2, YELLOW, "Some packet loss"),
        Grade::Poor => (1, Color32::from_rgb(214, 40, 34), "Bad connection"),
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(13.0, 11.0), egui::Sense::hover());
    for i in 0..3 {
        let left = rect.left() + i as f32 * 4.5;
        let bar = egui::Rect::from_min_max(
            egui::pos2(left, rect.bottom() - 5.0 - 3.0 * i as f32),
            egui::pos2(left + 3.0, rect.bottom()),
        );
        let color = if i < bars { color } else { color.gamma_multiply(0.45) };
        ui.painter().rect_filled(bar, 1.0, color);
    }
    response.on_hover_ui(|ui| {
        let share = |v: u16| format!("{:.1}%", v as f32 / 100.0);
        ui.label(word);
        ui.label(format!("Ping {} ms", q.ping_ms));
        ui.label(format!("Loss {} out, {} in", share(q.loss_out), q.loss_in.map_or("–".into(), share)));
    });
}

fn statistics(ui: &mut egui::Ui, r: &Report, drops: u32) {
    const AMBER: Color32 = Color32::from_rgb(200, 130, 30);
    let part = |ui: &mut egui::Ui, text: String, bad: bool| {
        let color = if bad { AMBER } else { ui.visuals().weak_text_color() };
        ui.colored_label(color, text);
    };
    let row = ui.horizontal_wrapped(|ui| {
        let s = r.connected.as_secs();
        let time = if s >= 3600 {
            format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        } else {
            format!("{}:{:02}", s / 60, s % 60)
        };
        part(ui, format!("Connected {time}"), false);
        ui.separator();
        let ping = r.ping.as_secs_f32() * 1000.0;
        part(ui, if ping < 1.0 { "Ping <1 ms".into() } else { format!("Ping {ping:.0} ms") }, ping > 150.0);
        ui.separator();
        let incoming = r.loss_in.map_or("–".into(), |l| format!("{:.1}%", l * 100.0));
        let worst = r.loss_out.max(r.loss_in.unwrap_or(0.0));
        part(ui, format!("Loss {:.1}% out, {incoming} in", r.loss_out * 100.0), worst > 0.03);
    });
    row.response.on_hover_ui(|ui| {
        ui.label("Packet loss over the last 30 seconds.");
        ui.label("Out: what you send. In: other people's voices, shown once someone talks.");
        ui.label(match drops {
            0 => "The connection has not dropped.".to_owned(),
            1 => "The connection dropped once and was restored.".to_owned(),
            n => format!("The connection dropped {n} times and was restored."),
        });
    });
}

fn percent(value: &mut f32, max: f32) -> egui::Slider<'_> {
    egui::Slider::new(value, 0.0..=max)
        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
        .custom_parser(|s| s.trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let (before, view) = self.view();
        let mut config = before.clone();
        egui::Panel::top("connection").show(ui, |ui| self.connection(ui, &mut config, &view));
        egui::Panel::bottom("controls").show(ui, |ui| self.controls(ui, &before, &view));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if self.settings_open {
                    ui.horizontal(|ui| {
                        ui.heading("Settings");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Done").clicked() {
                                self.settings_open = false;
                                self.choosing = None;
                            }
                        });
                    });
                    self.settings(ui, &mut config, &view);
                } else {
                    self.channels(ui, &mut config, &view);
                }
            });
        });
        if let Some((channel, mut password)) = self.password_for.take() {
            let mut keep = true;
            egui::Modal::new(egui::Id::unique("password")).show(ui.ctx(), |ui| {
                ui.label(format!("Password for {}", channel.name));
                let field = ui.add(egui::TextEdit::singleline(&mut password).password(true));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                field.request_focus();
                ui.horizontal(|ui| {
                    if ui.button("Join").clicked() || enter {
                        self.state.lock().join(channel.id, password.clone());
                        keep = false;
                    }
                    keep &= !ui.button("Cancel").clicked();
                });
            });
            self.password_for = keep.then_some((channel, password));
        }
        if config != before {
            self.store(&config);
        }
        // Talk indicators and the level meter change without input events.
        ui.ctx().request_repaint_after(Duration::from_millis(if self.settings_open { 40 } else { 100 }));
    }
}
