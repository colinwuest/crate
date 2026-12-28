//! How everything looks: colours from the logo, the typeface of Windows, and drawn icons.

use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, FontFamily, FontId, Rect, RichText, Stroke, TextStyle};
use egui::{Painter, Response, Role, Sense, Shape, Ui, Vec2, WidgetInfo};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Used by name, so that light and dark windows can each have a readable version.
#[derive(Clone, Copy)]
pub struct Look {
    pub ground: Color32,
    pub card: Color32,
    /// Things to click, and with the pointer on them.
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub red: Color32,
}

const DARK: Look = Look {
    ground: Color32::from_rgb(23, 27, 25),
    card: Color32::from_rgb(33, 39, 36),
    raised: Color32::from_rgb(47, 55, 51),
    hover: Color32::from_rgb(60, 70, 65),
    line: Color32::from_rgb(50, 58, 54),
    text: Color32::from_rgb(234, 238, 235),
    weak: Color32::from_rgb(160, 171, 164),
    accent: Color32::from_rgb(232, 164, 66),
    on_accent: Color32::from_rgb(33, 24, 8),
    green: Color32::from_rgb(104, 208, 124),
    yellow: Color32::from_rgb(230, 190, 60),
    red: Color32::from_rgb(242, 124, 112),
};

const LIGHT: Look = Look {
    ground: Color32::from_rgb(240, 243, 240),
    card: Color32::from_rgb(255, 255, 255),
    raised: Color32::from_rgb(231, 235, 231),
    hover: Color32::from_rgb(217, 223, 218),
    line: Color32::from_rgb(219, 225, 220),
    text: Color32::from_rgb(28, 35, 31),
    weak: Color32::from_rgb(92, 103, 96),
    accent: Color32::from_rgb(232, 164, 66),
    on_accent: Color32::from_rgb(33, 24, 8),
    green: Color32::from_rgb(24, 128, 56),
    yellow: Color32::from_rgb(150, 98, 0),
    red: Color32::from_rgb(192, 48, 40),
};

pub fn look(ui: &Ui) -> Look {
    if ui.visuals().dark_mode {
        DARK
    } else {
        LIGHT
    }
}

pub const ROUND: CornerRadius = CornerRadius::same(8);

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn heading(text: &str) -> RichText {
    RichText::new(text).font(strong(18.0))
}

/// To be called first in every picture. Whether everything is set up: typefaces only are with the next one.
pub fn ready(ctx: &egui::Context) -> bool {
    let done = egui::Id::unique("theme");
    if ctx.data(|d| d.get_temp::<bool>(done)).is_some() {
        return true;
    }
    ctx.data_mut(|d| d.insert_temp(done, true));
    ctx.set_fonts(fonts(&PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("Fonts")));
    for (theme, look) in [(egui::Theme::Dark, DARK), (egui::Theme::Light, LIGHT)] {
        ctx.style_mut_of(theme, |style| dress(style, &look));
    }
    ctx.request_repaint();
    false
}

/// Those of Windows if they are there, before the built-in ones.
fn fonts(folder: &Path) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (family, file) in
        [(FontFamily::Proportional, "segoeui.ttf"), (FontFamily::Name("strong".into()), "seguisb.ttf")]
    {
        let mut names = fallback.clone();
        if let Ok(data) = std::fs::read(folder.join(file)) {
            fonts.font_data.insert(file.into(), Arc::new(egui::FontData::from_owned(data)));
            names.insert(0, file.into());
        }
        // Has many symbols that the others lack.
        if let Ok(data) = std::fs::read(folder.join("seguisym.ttf")) {
            fonts.font_data.insert("seguisym.ttf".into(), Arc::new(egui::FontData::from_owned(data)));
            names.push("seguisym.ttf".into());
        }
        fonts.families.insert(family, names);
    }
    fonts
}

fn dress(style: &mut egui::Style, look: &Look) {
    for (name, size) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.0)] {
        style.text_styles.insert(name, FontId::proportional(size));
    }
    style.text_styles.insert(TextStyle::Heading, strong(18.0));
    let s = &mut style.spacing;
    s.item_spacing = vec2(8.0, 6.0);
    s.button_padding = vec2(12.0, 5.0);
    s.interact_size = vec2(40.0, 28.0);
    s.combo_height = 320.0;
    s.slider_rail_height = 5.0;
    let v = &mut style.visuals;
    v.panel_fill = look.ground;
    v.window_fill = look.card;
    v.window_stroke = Stroke::new(1.0, look.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = ROUND;
    v.text_edit_bg_color = Some(look.ground);
    v.extreme_bg_color = look.ground;
    v.faint_bg_color = look.raised;
    v.weak_text_color = Some(look.weak);
    v.selection.bg_fill = look.accent;
    v.selection.stroke = Stroke::new(1.0, look.on_accent);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    let w = &mut v.widgets;
    for (state, fill, edge) in [
        (&mut w.noninteractive, look.card, look.line),
        (&mut w.inactive, look.raised, look.line),
        (&mut w.hovered, look.hover, look.weak),
        (&mut w.active, look.hover, look.accent),
        (&mut w.open, look.hover, look.line),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, edge);
        state.fg_stroke = Stroke::new(1.0, look.text);
        state.corner_radius = ROUND;
        state.expansion = 0.0;
    }
}

/// Something that belongs together.
pub fn card<R>(ui: &mut Ui, tint: Option<Color32>, add: impl FnOnce(&mut Ui) -> R) -> R {
    let look = look(ui);
    let fill = tint.map_or(look.card, |t| look.card.lerp_to_gamma(t, 0.14));
    let edge = tint.map_or(look.line, |t| look.card.lerp_to_gamma(t, 0.5));
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The one button that matters most here.
pub fn primary(ui: &Ui, text: &str) -> egui::Button<'static> {
    let look = look(ui);
    egui::Button::new(RichText::new(text).font(strong(14.0)).color(look.on_accent)).fill(look.accent)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Microphone,
    Sound,
    Settings,
    Lock,
    Game,
    Speech,
    Radio,
    Headset,
    Bolt,
    Leave,
    Enter,
    Clock,
    Signal,
    Up,
    Down,
    Close,
    Shield,
}

/// Drawn, as not every Windows has the same symbols in its typefaces.
pub fn icon(p: &Painter, icon: Icon, center: egui::Pos2, color: Color32, crossed: bool) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let pen = Stroke::new(1.6, color);
    let arc = |middle: egui::Pos2, r: f32, from: f32, to: f32| {
        let points = (0..=12).map(|i| {
            let a = (from + (to - from) * i as f32 / 12.0).to_radians();
            middle + r * vec2(a.cos(), a.sin())
        });
        p.add(Shape::line(points.collect(), pen));
    };
    match icon {
        Icon::Microphone => {
            p.rect_filled(Rect::from_center_size(at(0.0, -3.0), vec2(6.0, 10.0)), 3.0, color);
            arc(at(0.0, -1.0), 5.5, 0.0, 180.0);
            p.line_segment([at(0.0, 4.5), at(0.0, 7.5)], pen);
            p.line_segment([at(-3.0, 7.5), at(3.0, 7.5)], pen);
        }
        Icon::Sound => {
            p.rect_filled(Rect::from_min_max(at(-7.5, -2.5), at(-3.5, 2.5)), 1.0, color);
            p.add(Shape::convex_polygon(
                vec![at(-4.5, -2.5), at(0.0, -6.0), at(0.0, 6.0), at(-4.5, 2.5)],
                color,
                Stroke::NONE,
            ));
            arc(at(0.5, 0.0), 3.5, -50.0, 50.0);
            arc(at(0.5, 0.0), 7.0, -50.0, 50.0);
        }
        Icon::Settings => {
            for (y, knob) in [(-5.0, 2.5), (0.0, -2.5), (5.0, 1.0)] {
                p.line_segment([at(-7.0, y), at(7.0, y)], pen);
                p.circle_filled(at(knob, y), 2.4, color);
            }
        }
        Icon::Lock => {
            p.rect_filled(Rect::from_min_max(at(-4.5, -1.0), at(4.5, 6.0)), 1.5, color);
            arc(at(0.0, -1.5), 3.0, 180.0, 360.0);
        }
        Icon::Game => {
            let body = Rect::from_min_max(at(-8.0, -5.0), at(8.0, 5.0));
            p.rect_stroke(body, 5.0, Stroke::new(1.4, color), egui::StrokeKind::Inside);
            p.line_segment([at(-5.5, 0.0), at(-1.5, 0.0)], Stroke::new(1.3, color));
            p.line_segment([at(-3.5, -2.0), at(-3.5, 2.0)], Stroke::new(1.3, color));
            p.circle_filled(at(2.4, 1.2), 1.1, color);
            p.circle_filled(at(4.8, -1.2), 1.1, color);
        }
        Icon::Speech => {
            p.rect_filled(Rect::from_min_max(at(-7.0, -6.0), at(7.0, 3.5)), 3.0, color);
            triangle(p, [at(-4.0, 3.0), at(1.0, 3.0), at(-4.0, 7.5)], color);
        }
        Icon::Radio => {
            p.rect_filled(Rect::from_min_max(at(-6.0, -2.0), at(1.5, 8.0)), 1.5, color);
            p.line_segment([at(-4.5, -1.0), at(-4.5, -8.0)], pen);
            arc(at(-1.5, -4.5), 4.0, -45.0, 45.0);
            arc(at(-1.5, -4.5), 7.5, -45.0, 45.0);
        }
        Icon::Headset => {
            arc(at(0.0, 0.0), 6.2, 180.0, 360.0);
            p.rect_filled(Rect::from_min_max(at(-7.5, -0.5), at(-4.0, 5.5)), 1.5, color);
            p.rect_filled(Rect::from_min_max(at(4.0, -0.5), at(7.5, 5.5)), 1.5, color);
            p.add(Shape::line(vec![at(6.0, 5.0), at(4.5, 7.5), at(0.5, 7.5)], pen));
        }
        Icon::Bolt => {
            triangle(p, [at(2.0, -8.0), at(-5.0, 1.0), at(1.0, 1.0)], color);
            triangle(p, [at(-2.0, 8.0), at(5.0, -1.0), at(-1.0, -1.0)], color);
        }
        Icon::Leave => {
            arc(at(0.0, 0.5), 6.0, -50.0, 230.0);
            p.line_segment([at(0.0, -7.5), at(0.0, -0.5)], pen);
        }
        Icon::Enter => {
            p.line_segment([at(-6.0, 0.0), at(5.0, 0.0)], pen);
            p.add(Shape::line(vec![at(1.0, -4.5), at(5.5, 0.0), at(1.0, 4.5)], pen));
        }
        Icon::Clock => {
            p.circle_stroke(center, 5.5, Stroke::new(1.4, color));
            p.add(Shape::line(vec![at(0.0, -3.2), at(0.0, 0.3), at(2.4, 1.4)], Stroke::new(1.3, color)));
        }
        Icon::Signal => {
            for (i, top) in [1.0, -2.0, -5.0].into_iter().enumerate() {
                let left = -6.0 + 4.5 * i as f32;
                p.rect_filled(Rect::from_min_max(at(left, top), at(left + 3.0, 5.0)), 1.0, color);
            }
        }
        Icon::Up | Icon::Down => {
            let s = if icon == Icon::Up { 1.0 } else { -1.0 };
            p.line_segment([at(0.0, 5.0 * s), at(0.0, -4.0 * s)], pen);
            p.add(Shape::line(vec![at(-3.5, -s), at(0.0, -4.8 * s), at(3.5, -s)], pen));
        }
        Icon::Close => {
            p.line_segment([at(-4.0, -4.0), at(4.0, 4.0)], pen);
            p.line_segment([at(-4.0, 4.0), at(4.0, -4.0)], pen);
        }
        Icon::Shield => {
            let half = [(0.0, -7.0), (5.5, -5.0), (5.5, 0.0), (3.8, 4.0), (0.0, 7.0)];
            let other = half[1..4].iter().rev().map(|(x, y)| (-x, *y));
            let points = half.into_iter().chain(other).map(|(x, y)| at(x, y)).collect();
            p.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
    }
    if crossed {
        p.line_segment([at(-7.5, -7.5), at(7.5, 7.5)], Stroke::new(2.0, color));
    }
}

fn triangle(p: &Painter, points: [egui::Pos2; 3], color: Color32) {
    p.add(Shape::convex_polygon(points.into(), color, Stroke::NONE));
}

/// An icon that says what it means when pointed at, and to screen readers.
pub fn symbol(ui: &mut Ui, symbol: Icon, color: Color32, crossed: bool, meaning: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, meaning));
    icon(ui.painter(), symbol, rect.center(), color, crossed);
    response.on_hover_text(meaning)
}

/// A small button that does the same.
pub fn icon_button(ui: &mut Ui, symbol: Icon, meaning: &str) -> Response {
    let look = look(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(34.0, 28.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, meaning));
    ui.painter().rect_filled(rect, ROUND, if response.hovered() { look.hover } else { look.raised });
    focus(ui, &response, rect);
    icon(ui.painter(), symbol, rect.center(), look.text, false);
    response.on_hover_text(meaning)
}

/// One of the big ones at the bottom. `tint` makes it stand out.
pub fn big_button(ui: &mut Ui, width: f32, symbol: Icon, crossed: bool, text: &str, tint: Option<Color32>) -> Response {
    let look = look(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 38.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, tint.is_some(), text));
    let ground = if response.hovered() { look.hover } else { look.raised };
    let fill = tint.map_or(ground, |t| ground.lerp_to_gamma(t, 0.2));
    let color = tint.unwrap_or(look.text);
    ui.painter().rect_filled(rect, ROUND, fill);
    focus(ui, &response, rect);
    icon(ui.painter(), symbol, rect.center(), color, crossed);
    response.on_hover_text(text)
}

/// Those who use the keyboard see where they are.
fn focus(ui: &Ui, response: &Response, rect: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(rect, ROUND, Stroke::new(1.5, look(ui).accent), egui::StrokeKind::Inside);
    }
}

/// A line that is switched on or off by a click anywhere on it.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let look = look(ui);
    const KNOB: Vec2 = vec2(36.0, 20.0);
    let width = ui.available_width();
    let text_ = ui.painter().layout(text.to_owned(), FontId::proportional(14.0), look.text, width - KNOB.x - 12.0);
    let (rect, mut response) = ui.allocate_exact_size(vec2(width, text_.size().y.max(28.0)), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::Switch, true, *on, text));
    focus(ui, &response, rect.expand(2.0));
    ui.painter().galley(pos2(rect.left(), rect.center().y - text_.size().y / 2.0), text_, look.text);
    let track = Rect::from_center_size(pos2(rect.right() - KNOB.x / 2.0, rect.center().y), KNOB);
    let share = ui.ctx().animate_bool_responsive(response.id, *on);
    let off = if response.hovered() { look.hover } else { look.raised };
    ui.painter().rect(
        track,
        KNOB.y / 2.0,
        off.lerp_to_gamma(look.accent, share),
        Stroke::new(1.0, look.weak.lerp_to_gamma(look.accent, share)),
        egui::StrokeKind::Inside,
    );
    let x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, share);
    ui.painter().circle_filled(pos2(x, track.center().y), 6.0, look.weak.lerp_to_gamma(look.on_accent, share));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_a_font() {
        for folder in ["C:/Windows/Fonts", "no such folder"] {
            let fonts = fonts(Path::new(folder));
            for family in [FontFamily::Proportional, FontFamily::Name("strong".into())] {
                let names = &fonts.families[&family];
                assert!(!names.is_empty() && names.iter().all(|n| fonts.font_data.contains_key(n)), "{names:?}");
            }
        }
    }
}
