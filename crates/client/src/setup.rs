//! What someone sees who installs or removes CRATE.

use crate::install::{self, Places};
use crate::theme;
use eframe::egui;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub fn icon() -> egui::IconData {
    let (size, rgba) = crate::country::picture(include_bytes!("../assets/icon.png")).expect("built in");
    egui::IconData { rgba, width: size[0] as u32, height: size[1] as u32 }
}

pub fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let icon = icon();
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
}

pub fn uninstall(places: anyhow::Result<Places>, quiet: bool) -> ExitCode {
    if !quiet && !install::ask("Remove CRATE from this PC?\n\nYour settings are kept.") {
        return ExitCode::SUCCESS;
    }
    let result = places.and_then(|p| install::uninstall(&p));
    finish(quiet, result.map(|()| "CRATE has been removed."))
}

fn finish(quiet: bool, result: anyhow::Result<&str>) -> ExitCode {
    let failed = result.is_err();
    let text = result.map_or_else(|e| format!("That did not work: {e:#}"), str::to_owned);
    if !quiet {
        install::tell(&text);
    } else if failed {
        eprintln!("{text}");
    }
    ExitCode::from(u8::from(failed))
}

/// Installs without questions, then starts what was installed.
pub fn install(source: PathBuf, quiet: bool) -> eframe::Result<ExitCode> {
    let work = move || Places::usual().and_then(|p| install::install(&p, &source).map(|()| p.program()));
    if quiet {
        return Ok(finish(true, work().map(|_| "")));
    }
    let (done, result) = channel();
    std::thread::spawn(move || done.send(work()));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon())
            .with_inner_size([280.0, 300.0])
            .with_decorations(false)
            .with_resizable(false),
        centered: true,
        ..Default::default()
    };
    let window = Window::new(result);
    eframe::run_native("CRATE Setup", options, Box::new(|_| Ok(Box::new(window)))).map(|()| ExitCode::SUCCESS)
}

pub struct Window {
    result: Receiver<anyhow::Result<PathBuf>>,
    logo: Option<egui::TextureHandle>,
    since: Instant,
    error: Option<String>,
}

impl Window {
    /// `result` brings the program to start, once it is installed.
    pub fn new(result: Receiver<anyhow::Result<PathBuf>>) -> Self {
        Self { result, logo: None, since: Instant::now(), error: None }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if !theme::ready(ui.ctx()) {
            return;
        }
        // Long enough to see what is going on.
        if self.error.is_none() && self.since.elapsed() > Duration::from_millis(1200) {
            let started = match self.result.try_recv() {
                Ok(result) => Some(result.and_then(|program| install::start(&program, &[]))),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("it stopped unexpectedly"))),
            };
            match started {
                Some(Ok(())) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Some(Err(e)) => self.error = Some(format!("{e:#}")),
                None => {}
            }
        }
        let logo = self.logo.get_or_insert_with(|| logo(ui.ctx()));
        let logo = egui::load::SizedTexture::new(logo.id(), [112.0, 112.0]);
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(38.0);
                ui.image(logo);
                ui.add_space(14.0);
                ui.label(egui::RichText::new("CRATE").font(theme::strong(22.0)));
                ui.add_space(10.0);
                if let Some(error) = &self.error {
                    ui.label(format!("Could not install: {error}"));
                    if ui.button("Close").clicked() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else {
                    ui.weak("Installing…");
                    ui.add_space(6.0);
                    ui.add(egui::Spinner::new().size(24.0).color(theme::look(ui).accent));
                }
            });
        });
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }
}
