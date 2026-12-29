//! The window: what there is to see and click.

use crate::config::{Activation, Config};
use crate::country::{self, Shown};
use crate::net::{Network, IDENTITY_CHANGED};
use crate::state::{Link, Shared};
use crate::stats::Report;
use crate::theme::{self, big_button, card, look, switch, Icon};
use crate::update::{self, Progress};
use crate::{audio, keys};
use acre_proto::{Ban, Channel, Country, Grade, Person, Quality, User};
use eframe::egui::{self, pos2, vec2, Align, Color32, FontId, Layout, Rect, RichText, Role, Sense, WidgetInfo};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Talk,
    MuteMicrophone,
    MuteSound,
}

pub struct App {
    /// Looks for a held key, when choosing one.
    pub pressed: fn() -> Option<u16>,
    program: PathBuf,
    update: update::Status,
    state: Shared,
    network: Network,
    settings_open: bool,
    choosing: Option<Key>,
    password_for: Option<(Channel, String)>,
    dismissing: Option<Dismissal>,
    admin_password: String,
    /// Microphones, speakers.
    devices: [Vec<(String, String)>; 2],
    flags: Option<egui::TextureHandle>,
    logo: Option<egui::TextureHandle>,
    /// Of the window, as last set.
    title: String,
}

/// Somebody about to be kicked or banned.
struct Dismissal {
    id: u16,
    name: String,
    ban: bool,
    reason: String,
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
    warning: Option<String>,
    /// The one in effect, and whether there is a choice.
    activation: Activation,
    voice_activation: bool,
    /// Whether we are an administrator, if that is possible here, and who is banned.
    admin: Option<bool>,
    bans: Vec<Ban>,
}

impl App {
    pub fn new(program: PathBuf, state: Shared, network: Network, update: update::Status) -> Self {
        Self {
            pressed: keys::any_down,
            program,
            update,
            state,
            network,
            settings_open: false,
            choosing: None,
            password_for: None,
            dismissing: None,
            admin_password: String::new(),
            devices: Default::default(),
            flags: None,
            logo: None,
            title: crate::install::title(None),
        }
    }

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
            activation: s.activation(),
            voice_activation: s.voice_activation || s.online().is_none(),
            admin: s.online().filter(|o| o.administrators).map(|o| o.am_admin()),
            bans: s.online().map_or(Vec::new(), |o| o.bans.clone()),
            problems: s.problems.iter().map(|(k, v)| (*k, v.clone())).collect(),
            warning: s.warning.as_ref().filter(|w| w.1.elapsed() < WARNING).map(|w| w.0.clone()),
        };
        (s.config.clone(), view)
    }

    /// What is above everything else, if there is anything to say.
    fn top(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        let look = look(ui);
        if let Some(r) = &v.report {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Leave, "Disconnect").clicked() {
                        self.network.disconnect();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        statistics(ui, r, v.drops);
                    });
                });
            });
        }
        let update = self.update.lock().clone();
        if let Progress::Ready(version) = update {
            card(ui, Some(look.green), |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(look.green, format!("CRATE {version} is ready"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let button = ui.add_enabled(!v.in_game, egui::Button::new("Restart now"));
                        let button = button.on_hover_text("Otherwise it is installed at the next start");
                        if button.on_disabled_hover_text("Not while Arma is connected").clicked() {
                            self.store(c);
                            match update::apply_and_restart(&self.program, !v.offline) {
                                Ok(_) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                                Err(e) => *self.update.lock() = Progress::Failed(format!("{e:#}")),
                            }
                        }
                    });
                });
            });
        }
        if let Some(warning) = &v.warning {
            card(ui, Some(look.yellow), |ui| {
                ui.horizontal(|ui| {
                    let room = ui.available_width() - 34.0 - ui.spacing().item_spacing.x;
                    ui.vertical(|ui| {
                        ui.set_width(room);
                        ui.add(egui::Label::new(RichText::new(warning).color(look.yellow)).wrap());
                    });
                    if theme::icon_button(ui, Icon::Close, "OK").clicked() {
                        self.state.lock().warning = None;
                    }
                });
            });
        }
        for (area, problem) in &v.problems {
            card(ui, Some(look.red), |ui| {
                ui.colored_label(look.red, format!("{}{}: {problem}", area[..1].to_uppercase(), &area[1..]));
                if problem == IDENTITY_CHANGED && ui.button("Trust the new identity").clicked() {
                    self.state.lock().config.known_servers.remove(&c.server.trim().to_lowercase());
                    self.network.connect();
                }
            });
        }
    }

    fn logo(&mut self, ui: &mut egui::Ui, size: f32) {
        let logo = self.logo.get_or_insert_with(|| crate::setup::logo(ui.ctx()));
        ui.image(egui::load::SizedTexture::new(logo.id(), [size, size]));
    }

    fn login(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        ui.vertical_centered(|ui| {
            ui.add_space(14.0);
            self.logo(ui, 72.0);
            ui.label(RichText::new("CRATE").font(theme::strong(22.0)));
            ui.add_space(6.0);
        });
        card(ui, None, |ui| {
            let field = |ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str, hide: bool| {
                let l = ui.label(label);
                let edit = egui::TextEdit::singleline(text).hint_text(hint).password(hide);
                let edit = ui.add(edit.desired_width(f32::INFINITY).margin(vec2(10.0, 7.0))).labelled_by(l.id);
                ui.add_space(4.0);
                edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
            };
            let mut enter = field(ui, "Your name", &mut c.name, "", false);
            enter |= field(ui, "Server", &mut c.server, "voice.example.org", false);
            enter |= field(ui, "Password", &mut c.password, "", true);
            switch(ui, &mut c.connect_on_start, "Connect when started");
            ui.add_space(4.0);
            let ready = !c.name.trim().is_empty() && !c.server.trim().is_empty();
            let button = theme::primary(ui, "Connect").min_size(vec2(ui.available_width(), 38.0));
            let clicked = ui.vertical_centered(|ui| ui.add_enabled(ready, button).clicked()).inner;
            if clicked || (enter && ready) {
                self.store(c);
                self.network.connect();
            }
        });
    }

    fn connecting(&mut self, ui: &mut egui::Ui, c: &Config, v: &View) {
        ui.vertical_centered(|ui| {
            ui.add_space(14.0);
            self.logo(ui, 72.0);
            ui.add_space(12.0);
            ui.label(match (v.retry_in, v.drops) {
                (Some(s), 1..) => format!("Connection lost. Reconnecting in {s} s…"),
                (Some(s), 0) => format!("No connection yet. Trying again in {s} s…"),
                (None, 1..) => format!("Reconnecting to {}…", c.server),
                (None, 0) => format!("Connecting to {}…", c.server),
            });
            ui.add_space(6.0);
            ui.add(egui::Spinner::new().size(24.0).color(look(ui).accent));
            ui.add_space(10.0);
            let wide = vec2(140.0, 34.0);
            // Its place stays, or the other would jump away when an attempt ends.
            let now = theme::primary(ui, "Now").min_size(wide);
            if ui.add_visible(v.retry_in.is_some(), now).clicked() {
                self.network.connect();
            }
            if ui.add(egui::Button::new("Cancel").min_size(wide)).clicked() {
                self.network.disconnect();
            }
        });
    }

    fn channels(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        let Some((me, _, channels, users)) = &v.online else { return };
        let here = users.iter().find(|r| r.user.id == *me).map(|r| r.user.channel);
        // What is inside another is on the same card.
        for group in channels.chunk_by(|_, next| next.depth > 0) {
            let look = look(ui);
            let frame = egui::Frame::new().fill(look.card).stroke((1.0, look.line)).corner_radius(10).inner_margin(4);
            frame.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for channel in group {
                    let mut people: Vec<_> = users.iter().filter(|r| r.user.channel == channel.id).collect();
                    people.sort_by_key(|r| r.user.name.to_lowercase());
                    let left = 18 * channel.depth.min(6) as i8;
                    let room = egui::Frame::new().inner_margin(egui::Margin { left, ..Default::default() });
                    room.show(ui, |ui| {
                        if channel_name(ui, channel, here == Some(channel.id), people.len()) {
                            if channel.locked {
                                self.password_for = Some((channel.clone(), String::new()));
                            } else {
                                self.state.lock().join(channel.id, String::new());
                            }
                        }
                        for row in people {
                            self.person(ui, c, row, row.user.id == *me, v.admin == Some(true));
                        }
                    });
                }
            });
        }
    }

    fn person(&mut self, ui: &mut egui::Ui, c: &mut Config, row: &Row, me: bool, admin: bool) {
        let Row { user, talking, person } = row;
        let look = look(ui);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        // By person, not by place: an open menu must not pass to somebody else when the list moves.
        let whole = ui.interact(rect, egui::Id::unique(("person", user.id)), Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        if *talking {
            ui.painter().rect_filled(rect, 6.0, look.card.lerp_to_gamma(look.green, 0.16));
        } else if whole.contains_pointer() && !me {
            ui.painter().rect_filled(rect, 6.0, look.raised);
        }
        let inside = rect.shrink2(vec2(10.0, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inside).layout(Layout::right_to_left(Align::Center)), |ui| {
            // From the right, so that the signals are below each other.
            match person.and_then(|p| p.quality) {
                Some(quality) => {
                    signal(ui, &quality);
                    // As wide for all, so that they are below each other.
                    let (place, ping) = ui.allocate_exact_size(vec2(PING, 16.0), Sense::hover());
                    let text = if quality.ping_ms == 0 { "<1 ms".into() } else { format!("{} ms", quality.ping_ms) };
                    ping.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
                    let (at, font) = (place.right_center(), FontId::proportional(13.0));
                    ui.painter().text(at, egui::Align2::RIGHT_CENTER, &text, font, look.weak);
                }
                None => ui.add_space(SIGNAL.x + PING + ui.spacing().item_spacing.x),
            }
            // Each kind has its place, so that one finds it at a glance.
            ui.spacing_mut().item_spacing.x = 6.0;
            let place = |ui: &mut egui::Ui, shown: Option<(Icon, Color32, bool, &str)>| match shown {
                Some((icon, color, crossed, meaning)) => drop(theme::symbol(ui, icon, color, crossed, meaning)),
                None => drop(ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover())),
            };
            place(ui, user.status.in_game.then_some((Icon::Game, look.weak, false, "in game")));
            let muted = match user.status {
                s if s.sound_muted => Some((Icon::Sound, look.red, true, "sound off")),
                s if s.microphone_muted => Some((Icon::Microphone, look.red, true, "mic off")),
                _ => None,
            };
            place(ui, muted);
            if c.people.get(&user.name) == Some(&0.0) {
                place(ui, Some((Icon::Sound, look.yellow, true, "silenced by you")));
            }
            if user.admin {
                place(ui, Some((Icon::Shield, look.weak, false, "administrator")));
            }
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                let (size, color) = if *talking { (5.0, look.green) } else { (3.0, look.weak) };
                ui.painter().circle_filled(dot.center(), size, color);
                match person.and_then(|p| p.country) {
                    Some(country) => self.flag(ui, country),
                    None => drop(ui.allocate_exact_size(FLAG, Sense::hover())),
                }
                let mut name = RichText::new(&user.name);
                if me || *talking {
                    name = name.font(theme::strong(14.0));
                }
                let label = ui.add(egui::Label::new(name).selectable(false).truncate());
                if !me {
                    label.on_hover_text(if admin { "Right-click for more" } else { "Right-click for volume" });
                }
            });
        });
        if !me {
            whole.context_menu(|ui| {
                let mut volume = c.people.get(&user.name).copied().unwrap_or(1.0);
                ui.label(format!("Volume of {}", user.name));
                if ui.add(percent(&mut volume, 3.0)).changed() {
                    c.people.insert(user.name.clone(), volume);
                }
                if ui.button("Reset").clicked() {
                    c.people.remove(&user.name);
                    ui.close();
                }
                if admin {
                    ui.separator();
                    for (ban, text) in [(false, "Kick…"), (true, "Ban…")] {
                        if ui.button(text).clicked() {
                            self.ask_to_dismiss(user.id, user.name.clone(), ban);
                            ui.close();
                        }
                    }
                }
            });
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
        let (rect, response) = ui.allocate_exact_size(FLAG, Sense::hover());
        ui.painter().image(sheet.id(), rect, uv, Color32::WHITE);
        // White flags need an edge on a white window, dark ones on a dark one.
        ui.painter().rect_stroke(
            rect,
            1.0,
            egui::Stroke::new(1.0, Color32::from_gray(128).gamma_multiply(0.5)),
            egui::StrokeKind::Inside,
        );
        response.on_hover_text(name);
    }

    /// Opens the settings or closes them.
    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        self.choosing = None;
        if self.settings_open {
            self.devices = [audio::devices(true), audio::devices(false)];
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, c: &Config, v: &View) {
        let look = look(ui);
        if v.activation == Activation::PushToTalk && c.talk_key.is_none() {
            ui.colored_label(look.red, "No push-to-talk key yet: choose one in Settings.");
        }
        // In the middle of the window, unless a narrow one needs the room for `right`.
        let game = |ui: &mut egui::Ui, color: Color32, text: &str, right: &str| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            let width = |t: &str| ui.painter().layout_no_wrap(t.to_owned(), font.clone(), color).size().x;
            let (row, gap) = (ui.max_rect(), ui.spacing().item_spacing.x);
            let whole = 18.0 + gap + width(text);
            let begin = (row.center().x - whole / 2.0).min(row.right() - width(right) - gap - whole);
            ui.add_space((begin - ui.cursor().left()).max(0.0));
            let (place, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            theme::icon(ui.painter(), Icon::Game, place.center(), color, false);
            ui.colored_label(color, text);
        };
        ui.horizontal(|ui| {
            use acre_core::Speaking::*;
            let (icon, color, text) = match (v.transmitting, v.speaking_as) {
                (true, Some(Radio)) => (Icon::Radio, look.green, "Talking on the radio"),
                (true, Some(Intercom)) => (Icon::Headset, look.green, "Talking on the intercom"),
                (true, Some(Zeus | God)) => (Icon::Bolt, look.green, "Talking as Zeus"),
                (true, _) => (Icon::Speech, look.green, "Talking"),
                _ => (Icon::Speech, look.line.lerp_to_gamma(look.weak, 0.4), "Not talking"),
            };
            theme::symbol(ui, icon, color, false, text);
            if v.in_game {
                let version = v.mod_version.map(|v| format!("ACRE2 {v}")).unwrap_or_default();
                game(ui, look.green, "Arma 3 connected", &version);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(version).weak()).truncate());
                });
            } else {
                game(ui, look.weak, "Waiting for Arma 3", "");
            }
        });
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 2.0 * ui.spacing().item_spacing.x) / 3.0;
            let (mic, sound) = (v.microphone_muted, v.sound_muted);
            let off = |muted: bool| muted.then_some(look.red);
            let text = if mic { "Mic is off" } else { "Mute mic" };
            let a = big_button(ui, width, Icon::Microphone, mic, text, off(mic)).clicked();
            let text = if sound { "Sound is off" } else { "Mute sound" };
            let b = big_button(ui, width, Icon::Sound, sound, text, off(sound)).clicked();
            if a || b {
                self.state.lock().set_muted(mic != a, sound != b);
            }
            let open = self.settings_open.then_some(ui.visuals().text_color());
            if big_button(ui, width, Icon::Settings, false, "Settings", open).clicked() {
                self.toggle_settings();
            }
        });
    }

    fn settings(&mut self, ui: &mut egui::Ui, c: &mut Config, v: &View) {
        let look = look(ui);
        section(ui, "Sound", |ui| {
            self.device(ui, "Speakers", 1, &mut c.speakers);
            line(ui, "Voice volume", |ui| slider(ui, &mut c.volume, 2.0));
        });
        section(ui, "Microphone", |ui| {
            self.device(ui, "Microphone", 0, &mut c.microphone);
            line(ui, "Mic level", |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(WIDE, 6.0), Sense::hover());
                let share = ((20.0 * v.level.max(1e-5).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
                ui.painter().rect_filled(rect, 3.0, look.raised);
                let part = Rect::from_min_size(rect.min, vec2(rect.width() * share, rect.height()));
                ui.painter().rect_filled(part, 3.0, look.green);
            });
            switch(ui, &mut c.automatic_gain, "Automatic volume")
                .on_hover_text("Brings your voice to the same loudness as everyone else's");
            if !c.automatic_gain {
                line(ui, "Mic volume", |ui| slider(ui, &mut c.microphone_gain, 4.0));
            }
            switch(ui, &mut c.noise_suppression, "Remove background noise");
            switch(ui, &mut c.echo_cancellation, "Remove echo")
                .on_hover_text("For speakers instead of a headset: keeps others from hearing themselves");
        });
        section(ui, "Talking", |ui| {
            ui.horizontal(|ui| {
                let size = vec2((ui.available_width() - ui.spacing().item_spacing.x) / 2.0, 32.0);
                for (way, text) in [(Activation::PushToTalk, "Push to talk"), (Activation::Voice, "Voice activation")] {
                    let button = egui::Button::selectable(v.activation == way, text).frame_when_inactive(true);
                    let possible = way == Activation::PushToTalk || v.voice_activation;
                    if ui.add_enabled(possible, button.min_size(size)).clicked() && v.voice_activation {
                        c.activation = way;
                    }
                }
            });
            if !v.voice_activation {
                ui.label(RichText::new("This server allows only push to talk.").small().color(look.yellow));
            }
            if v.activation == Activation::Voice {
                line(ui, "Sensitivity", |ui| {
                    let mut ease = 1.0 - c.voice_threshold;
                    ui.add(egui::Slider::new(&mut ease, 0.02..=0.95).show_value(false));
                    c.voice_threshold = 1.0 - ease;
                    if v.speech >= c.voice_threshold {
                        ui.colored_label(look.green, "Hears speech");
                    }
                });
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
                line(ui, label, |ui| self.key(ui, key, slot));
            }
            ui.label(
                RichText::new(
                    "Direct speech in game uses the push-to-talk key too. Radio keys are set in Arma, as before.",
                )
                .small()
                .weak(),
            );
        });
        section(ui, "General", |ui| {
            line(ui, "Flag", |ui| self.country(ui, c));
            switch(ui, &mut c.follow_game, "Move to the ACRE channel when Arma connects");
            switch(ui, &mut c.automatic_updates, "Install updates automatically")
                .on_hover_text("Asks GitHub for new versions every few hours. Never restarts by itself");
            let version = format!("CRATE {}", acre_update::CURRENT);
            let text = match &*self.update.lock() {
                Progress::Latest => format!("{version}, the latest version"),
                Progress::Downloading(new) => format!("{version}. Downloading {new}…"),
                Progress::Ready(new) => format!("{version}. {new} is ready"),
                Progress::Failed(e) => format!("{version}. No update: {e}"),
                Progress::Unknown => version,
            };
            ui.label(RichText::new(text).small().weak());
        });
    }

    fn administration(&mut self, ui: &mut egui::Ui, v: &View) {
        let Some(admin) = v.admin else { return };
        section(ui, "Administration", |ui| {
            if !admin {
                line(ui, "Password", |ui| {
                    let ready = !self.admin_password.is_empty();
                    let clicked = ui.add_enabled(ready, egui::Button::new("Log in")).clicked();
                    let field = egui::TextEdit::singleline(&mut self.admin_password).password(true);
                    let field = ui.add(field.desired_width(130.0).margin(vec2(10.0, 5.0)));
                    field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Administrator password"));
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if clicked || (enter && ready) {
                        self.state.lock().become_admin(std::mem::take(&mut self.admin_password));
                    }
                });
                return;
            }
            if v.bans.is_empty() {
                ui.label(RichText::new("Nobody is banned").weak());
            }
            for ban in &v.bans {
                ui.horizontal(|ui| {
                    let room = ui.available_width() - 34.0 - ui.spacing().item_spacing.x;
                    ui.vertical(|ui| {
                        ui.set_width(room);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(&ban.name).font(theme::strong(14.0))).truncate());
                        let text = format!("{}, by {}", ban.date, ban.by);
                        let why = if ban.reason.is_empty() { text } else { format!("{text}: {}", ban.reason) };
                        ui.add(egui::Label::new(RichText::new(why).small().weak()).wrap());
                    });
                    if theme::icon_button(ui, Icon::Close, "Lift this ban").clicked() {
                        self.state.lock().lift_ban(ban.number);
                    }
                });
            }
        });
    }

    /// Asks whether to kick or ban somebody.
    pub fn ask_to_dismiss(&mut self, id: u16, name: String, ban: bool) {
        self.dismissing = Some(Dismissal { id, name, ban, reason: String::new() });
    }

    fn dismissal(&mut self, ui: &mut egui::Ui) {
        let Some(mut d) = self.dismissing.take() else { return };
        let mut keep = true;
        egui::Modal::new(egui::Id::unique("dismissal")).show(ui.ctx(), |ui| {
            ui.set_width(260.0);
            let what = if d.ban { "Ban" } else { "Kick" };
            ui.add(egui::Label::new(RichText::new(format!("{what} {}?", d.name)).font(theme::strong(15.0))).truncate());
            let field = egui::TextEdit::singleline(&mut d.reason).hint_text("Reason, if you like");
            let field = ui.add(field.desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            field.request_focus();
            if d.ban {
                ui.label(RichText::new("Applies to this person's PC, under any name.").small().weak());
            }
            ui.horizontal(|ui| {
                if ui.add(theme::primary(ui, what)).clicked() || enter {
                    self.state.lock().dismiss(d.id, d.ban, std::mem::take(&mut d.reason));
                    keep = false;
                }
                keep &= !ui.button("Cancel").clicked();
            });
        });
        self.dismissing = keep.then_some(d);
    }

    fn device(&self, ui: &mut egui::Ui, label: &str, kind: usize, choice: &mut Option<String>) {
        let devices = &self.devices[kind];
        let now = match choice {
            None => "Windows default",
            Some(id) => devices.iter().find(|d| d.0 == *id).map_or("Unplugged (using default)", |d| &d.1),
        };
        line(ui, label, |ui| {
            egui::ComboBox::from_id_salt(label).width(WIDE).truncate().selected_text(now).show_ui(ui, |ui| {
                ui.selectable_value(choice, None, "Windows default");
                for (id, name) in devices {
                    ui.selectable_value(choice, Some(id.clone()), name);
                }
            });
        });
    }

    fn key(&mut self, ui: &mut egui::Ui, key: Key, slot: &mut Option<u16>) {
        if self.choosing == Some(key) {
            ui.colored_label(look(ui).yellow, "Press a key, or Esc to cancel");
            if let Some(k) = (self.pressed)() {
                const ESCAPE: u16 = 0x1b;
                if k != ESCAPE {
                    *slot = Some(k);
                }
                self.choosing = None;
            }
            return;
        }
        // From the right.
        let clear = slot.is_some() && theme::icon_button(ui, Icon::Close, "Clear").clicked();
        if ui.button(slot.map_or("Choose…".to_owned(), keys::name)).clicked() {
            self.choosing = Some(key);
        }
        if clear {
            *slot = None;
        }
    }

    fn country(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let named = |country: Option<Country>| country.and_then(country::find).map_or("not set", |f| f.1);
        let windows = format!("As in Windows ({})", named(country::region()));
        let text = match &c.country {
            Shown::Windows => windows.clone(),
            Shown::Nothing => "None".into(),
            chosen => named(chosen.country()).into(),
        };
        egui::ComboBox::from_id_salt("flag").width(WIDE).truncate().selected_text(text).show_ui(ui, |ui| {
            ui.selectable_value(&mut c.country, Shown::Windows, windows);
            ui.selectable_value(&mut c.country, Shown::Nothing, "None");
            for (code, name) in country::all() {
                ui.selectable_value(&mut c.country, Shown::Chosen(code.into()), name);
            }
        });
        if let Some(country) = c.country.country() {
            self.flag(ui, country);
        }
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

const FLAG: egui::Vec2 = vec2(18.0, 13.5);
const SIGNAL: egui::Vec2 = vec2(13.0, 11.0);
const PING: f32 = 46.0;
/// How long one stays, unless closed.
const WARNING: Duration = Duration::from_secs(20);
/// Of what there is to choose from in the settings.
const WIDE: f32 = 210.0;

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    card(ui, None, |ui| {
        ui.label(RichText::new(title).font(theme::strong(15.0)));
        add(ui);
    });
}

/// What it is on the left, its value on the right.
fn line(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

/// Whether someone wants to go there.
fn channel_name(ui: &mut egui::Ui, channel: &Channel, here: bool, people: usize) -> bool {
    let look = look(ui);
    let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let name = format!("{}{}", channel.name, if channel.locked { " (password)" } else { "" });
    row.widget_info(|| WidgetInfo::selected(Role::Button, true, here, &name));
    let mut join = false;
    let p = ui.painter();
    if here {
        p.rect_filled(rect, 6.0, look.card.lerp_to_gamma(look.accent, 0.22));
    } else if row.contains_pointer() {
        p.rect_filled(rect, 6.0, look.raised);
    }
    let middle = rect.center().y;
    let count = p.text(
        pos2(rect.right() - 10.0, middle),
        egui::Align2::RIGHT_CENTER,
        if people > 0 { people.to_string() } else { String::new() },
        FontId::proportional(13.0),
        look.weak,
    );
    let mut left = rect.left() + 10.0;
    if let Some(symbol) = channel.symbol {
        p.text(pos2(left + 9.0, middle), egui::Align2::CENTER_CENTER, symbol, FontId::proportional(15.0), look.text);
        left += 25.0;
    }
    let room = count.left() - left - 80.0;
    let text = p.layout_no_wrap(channel.name.clone(), theme::strong(14.0), look.text);
    let end = left + text.size().x.min(room);
    let clip = Rect::from_min_max(rect.min, pos2(end, rect.bottom()));
    p.with_clip_rect(clip.intersect(ui.clip_rect())).galley(pos2(left, middle - text.size().y / 2.0), text, look.text);
    if channel.locked {
        theme::icon(p, Icon::Lock, pos2(end + 14.0, middle - 1.0), look.weak, false);
    }
    if !here && row.contains_pointer() {
        let place = Rect::from_min_max(
            pos2(count.left() - 42.0, rect.top() + 1.0),
            pos2(count.left() - 8.0, rect.bottom() - 1.0),
        );
        let place = egui::UiBuilder::new().max_rect(place);
        join = ui.scope_builder(place, |ui| theme::icon_button(ui, Icon::Enter, "Join")).inner.clicked();
    }
    (join || row.on_hover_text("Double-click to join").double_clicked()) && !here
}

/// Bars as on a phone, so that it does not take telling colours apart.
fn signal(ui: &mut egui::Ui, q: &Quality) {
    let look = look(ui);
    let (bars, color, word) = match q.grade() {
        Grade::Good => (3, look.green, "Good connection"),
        Grade::Fair => (2, look.yellow, "Some packet loss"),
        Grade::Poor => (1, look.red, "Bad connection"),
    };
    let (rect, response) = ui.allocate_exact_size(SIGNAL, Sense::hover());
    for i in 0..3 {
        let left = rect.left() + i as f32 * 4.5;
        let bar = egui::Rect::from_min_max(
            egui::pos2(left, rect.bottom() - 5.0 - 3.0 * i as f32),
            egui::pos2(left + 3.0, rect.bottom()),
        );
        let color = if i < bars { color } else { color.gamma_multiply(0.3) };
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
    let part = |ui: &mut egui::Ui, icon: Icon, name: &str, value: String, bad: bool| {
        let look = look(ui);
        let color = if bad { look.yellow } else { look.weak };
        let text = ui.painter().layout_no_wrap(value, FontId::proportional(13.0), color);
        let (rect, response) = ui.allocate_exact_size(vec2(text.size().x + 19.0, 18.0), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{name} {}", text.text())));
        theme::icon(ui.painter(), icon, rect.left_center() + vec2(7.0, 0.0), color, false);
        ui.painter().galley(pos2(rect.left() + 19.0, rect.center().y - text.size().y / 2.0), text, color);
    };
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.spacing_mut().interact_size.y = 18.0;
        let time = clock(r.connected);
        part(ui, Icon::Clock, "Connected", time, false);
        let ping = r.ping.as_secs_f32() * 1000.0;
        let text = if ping < 1.0 { "<1 ms".into() } else { format!("{ping:.0} ms") };
        part(ui, Icon::Signal, "Ping", text, ping > 150.0);
        let incoming = r.loss_in.map_or("–".into(), |l| format!("{:.1}%", l * 100.0));
        part(ui, Icon::Up, "Loss out", format!("{:.1}%", r.loss_out * 100.0), r.loss_out > 0.03);
        part(ui, Icon::Down, "Loss in", incoming, r.loss_in.is_some_and(|l| l > 0.03));
    });
    row.response.on_hover_ui(|ui| {
        ui.label("Time connected, ping, and packet loss over the last 30 seconds.");
        ui.label("Up: what you send. Down: other people's voices, shown once someone talks.");
        ui.label(match drops {
            0 => "The connection has not dropped.".to_owned(),
            1 => "The connection dropped once and was restored.".to_owned(),
            n => format!("The connection dropped {n} times and was restored."),
        });
    });
}

/// As wide as the lists above and below it.
fn slider(ui: &mut egui::Ui, value: &mut f32, max: f32) {
    let size = vec2(WIDE, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().slider_width = WIDE - 66.0;
        ui.add(percent(value, max));
    });
}

fn percent(value: &mut f32, max: f32) -> egui::Slider<'_> {
    egui::Slider::new(value, 0.0..=max)
        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
        .custom_parser(|s| s.trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0))
}

impl App {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if !theme::ready(ui.ctx()) {
            return;
        }
        let (before, view) = self.view();
        let title = crate::install::title(view.online.as_ref().map(|o| o.1.as_str()));
        if title != self.title {
            self.title.clone_from(&title);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        let mut config = before.clone();
        let space = egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(12, 10));
        let ready = matches!(&*self.update.lock(), Progress::Ready(_));
        if view.online.is_some() || ready || view.warning.is_some() || !view.problems.is_empty() {
            let panel = egui::Panel::top("top")
                .frame(egui::Frame { inner_margin: egui::Margin { bottom: 0, ..space.inner_margin }, ..space })
                .show_separator_line(false);
            panel.show(ui, |ui| self.top(ui, &mut config, &view));
        }
        let panel = egui::Panel::bottom("controls").frame(space.fill(look(ui).card)).show_separator_line(false);
        panel.show(ui, |ui| self.controls(ui, &before, &view));
        if self.settings_open {
            // Outside of what scrolls, so that it is always there.
            let panel = egui::Panel::bottom("close").frame(space).show_separator_line(false);
            panel.show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let button = egui::Button::new("Close settings").min_size(vec2(ui.available_width(), 34.0));
                    if ui.add(button).clicked() {
                        self.toggle_settings();
                    }
                });
            });
        }
        egui::CentralPanel::default().frame(space).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if self.settings_open {
                    ui.label(theme::heading("Settings"));
                    self.settings(ui, &mut config, &view);
                    self.administration(ui, &view);
                } else if view.online.is_some() {
                    self.channels(ui, &mut config, &view);
                } else if view.offline {
                    self.login(ui, &mut config);
                } else {
                    self.connecting(ui, &before, &view);
                }
            });
        });
        if let Some((channel, mut password)) = self.password_for.take() {
            let mut keep = true;
            egui::Modal::new(egui::Id::unique("password")).show(ui.ctx(), |ui| {
                ui.set_width(240.0);
                ui.label(RichText::new(format!("Password for {}", channel.name)).font(theme::strong(15.0)));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut password)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .margin(vec2(10.0, 7.0)),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                field.request_focus();
                ui.horizontal(|ui| {
                    if ui.add(theme::primary(ui, "Join")).clicked() || enter {
                        self.state.lock().join(channel.id, password.clone());
                        keep = false;
                    }
                    keep &= !ui.button("Cancel").clicked();
                });
            });
            self.password_for = keep.then_some((channel, password));
        }
        self.dismissal(ui);
        if config != before {
            self.store(&config);
        }
        // Talk indicators and the level meter change without input events.
        ui.ctx().request_repaint_after(Duration::from_millis(if self.settings_open { 40 } else { 100 }));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }
}

fn clock(time: Duration) -> String {
    let s = time.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        hours => format!("{hours}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_in_hours_only_when_there_are_any() {
        let shown = [5, 65, 3599, 3600, 90_061].map(|s| clock(Duration::from_secs(s)));
        assert_eq!(shown, ["0:05", "1:05", "59:59", "1:00:00", "25:01:01"]);
    }
}
