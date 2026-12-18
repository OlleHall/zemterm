//! Modal dialogs drawn inside the window: text input, font picker and settings.

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::actions::Action;
use crate::canvas::{Canvas, Rect, draw_text, draw_text_in, text_width};
use crate::config::{self, ColorConfig, Config, RemoteHost, TabGroup, VoiceConfig};
use crate::encoding;
use crate::font::{FontLibrary, SetId};
use crate::lang::{self};
use crate::menu::MenuItem;
use crate::theme::Theme;

mod input;
pub use input::InputDialog;

mod font_picker;
pub use font_picker::{FontPicker, PickerPurpose};

mod settings;
pub use settings::SettingsDialog;

mod remotes;
pub use remotes::RemoteDialog;

mod voice;
pub use voice::VoiceDialog;

mod groups;
pub use groups::GroupDialog;

pub struct Ctx<'a> {
    pub fonts: &'a mut FontLibrary,
    pub ui: SetId,
    pub theme: &'a Theme,
    /// Terminal foreground and background, for font previews.
    pub term_colors: (u32, u32),
    pub scale: f64,
    /// Window area available to the dialog.
    pub bounds: Rect,
}

impl Ctx<'_> {
    fn s(&self, v: f64) -> i32 {
        (v * self.scale).round() as i32
    }

    fn line_h(&self) -> i32 {
        self.fonts.get(self.ui).cell_h
    }
}

pub enum DialogResult {
    FontSize(f32),
    RenameTab(String),
    StartProfile(String),
    Font { family: String, size: f32 },
    SettingsFont { family: String, size: f32 },
    Settings(Box<Config>),
    Remotes(Vec<RemoteHost>),
    Voice(VoiceConfig),
    Groups(Vec<TabGroup>),
}

pub enum Outcome {
    None,
    Redraw,
    Close,
    Done(DialogResult),
    OpenFontPicker,
    OpenRemotes,
    OpenVoice,
    Dropdown(Vec<MenuItem>, Rect),
}

// ---------------------------------------------------------------------------------------------
// Widgets

pub struct TextField {
    pub text: String,
    cursor: usize,
    select_all: bool,
}

impl TextField {
    pub fn new(text: impl Into<String>) -> TextField {
        let text = text.into();
        TextField { cursor: text.len(), text, select_all: true }
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if s.is_empty() {
            return;
        }
        if self.select_all {
            self.text.clear();
            self.cursor = 0;
            self.select_all = false;
        }
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    /// Returns true when the key was consumed.
    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> bool {
        if mods.control_key() {
            if let Key::Character(c) = &ev.logical_key
                && c.eq_ignore_ascii_case("a")
            {
                self.select_all = true;
                return true;
            }
            return false;
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Backspace) => {
                if self.select_all {
                    self.text.clear();
                    self.cursor = 0;
                } else if self.cursor > 0 {
                    let p = self.prev();
                    self.text.replace_range(p..self.cursor, "");
                    self.cursor = p;
                }
                self.select_all = false;
                true
            },
            Key::Named(NamedKey::Delete) => {
                if self.select_all {
                    self.text.clear();
                    self.cursor = 0;
                } else if self.cursor < self.text.len() {
                    let n = self.next();
                    self.text.replace_range(self.cursor..n, "");
                }
                self.select_all = false;
                true
            },
            Key::Named(NamedKey::ArrowLeft) => {
                self.cursor = if self.select_all { 0 } else { self.prev() };
                self.select_all = false;
                true
            },
            Key::Named(NamedKey::ArrowRight) => {
                self.cursor = if self.select_all { self.text.len() } else { self.next() };
                self.select_all = false;
                true
            },
            Key::Named(NamedKey::Home) => {
                self.cursor = 0;
                self.select_all = false;
                true
            },
            Key::Named(NamedKey::End) => {
                self.cursor = self.text.len();
                self.select_all = false;
                true
            },
            _ => match ev.text.as_deref() {
                Some(t) if !t.is_empty() && !t.chars().any(char::is_control) => {
                    self.insert(t);
                    true
                },
                _ => false,
            },
        }
    }

    pub fn click_end(&mut self) {
        self.select_all = false;
        self.cursor = self.text.len();
    }

    pub fn draw(&self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, focused: bool) {
        let t = ctx.theme;
        cv.fill(r, t.field_bg);
        cv.outline(r, if focused { t.accent } else { t.field_border }, 1);
        let pad = ctx.s(6.0);
        let inner = Rect::new(r.x + pad, r.y, r.w - 2 * pad, r.h);
        let (line_h, baseline) = {
            let f = ctx.fonts.get(ctx.ui);
            (f.cell_h, f.baseline)
        };
        let ty = r.y + (r.h - line_h) / 2;
        // Scroll the text so that the caret stays visible.
        let caret_x = text_width(ctx.fonts, ctx.ui, &self.text[..self.cursor]);
        let shift = (caret_x - inner.w + 2).max(0);
        cv.set_clip(inner);
        if focused && self.select_all && !self.text.is_empty() {
            let w = text_width(ctx.fonts, ctx.ui, &self.text);
            cv.fill(Rect::new(inner.x - shift, ty, w, line_h), t.hover_bg);
        }
        draw_text(cv, ctx.fonts, ctx.ui, inner.x - shift, ty + baseline, &self.text, t.text);
        if focused && !self.select_all {
            cv.fill(Rect::new(inner.x - shift + caret_x, ty, ctx.s(1.0).max(1), line_h), t.text);
        }
        cv.reset_clip();
    }
}

fn draw_button(cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, label: &str, primary: bool, focused: bool) {
    let t = ctx.theme;
    cv.fill(r, if primary { t.button_primary_bg } else { t.button_bg });
    cv.outline(r, if focused || primary { t.accent } else { t.field_border }, 1);
    if focused {
        cv.outline(r.inset(2), t.accent, 1);
    }
    draw_text_in(cv, ctx.fonts, ctx.ui, r, label, t.text, true);
}

fn draw_dropdown(cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, label: &str, focused: bool) {
    let t = ctx.theme;
    cv.fill(r, t.button_bg);
    cv.outline(r, if focused { t.accent } else { t.field_border }, 1);
    let pad = ctx.s(8.0);
    let arrow = ctx.s(18.0);
    draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(r.x + pad, r.y, r.w - pad - arrow, r.h), label, t.text, false);
    let ax = (r.right() - arrow / 2 - pad / 2) as f32;
    let ay = r.y as f32 + r.h as f32 / 2.0;
    let s = 3.5 * ctx.scale as f32;
    cv.line(ax - s, ay - s / 2.0, ax, ay + s / 2.0, 1.4 * ctx.scale as f32, t.text);
    cv.line(ax, ay + s / 2.0, ax + s, ay - s / 2.0, 1.4 * ctx.scale as f32, t.text);
}

/// Sample text and the 16 palette colors (normal above bright) on the scheme's background.
fn draw_color_preview(cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, colors: &ColorConfig) {
    let color = |s: &str| config::parse_color(s).unwrap_or(0);
    cv.fill(r, ctx.theme.field_border);
    let inner = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
    cv.fill(inner, color(&colors.background));
    let pad = ctx.s(6.0);
    let tr = Rect::new(inner.x + pad, inner.y, inner.w - 2 * pad, inner.h);
    let tw = draw_text_in(cv, ctx.fonts, ctx.ui, tr, "Aa", color(&colors.foreground), false);
    let x0 = tr.x + tw + pad;
    let (w, h) = ((inner.right() - pad - x0) / 8, (inner.h - 2 * pad) / 2);
    if w <= 0 || h <= 0 {
        return;
    }
    for i in 0..8 {
        let x = x0 + i as i32 * w;
        cv.fill(Rect::new(x, inner.y + pad, w, h), color(&colors.normal[i]));
        cv.fill(Rect::new(x, inner.y + pad + h, w, h), color(&colors.bright[i]));
    }
}

fn draw_checkbox(cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, label: &str, checked: bool, focused: bool) {
    let t = ctx.theme;
    let size = ctx.s(16.0);
    let b = Rect::new(r.x, r.y + (r.h - size) / 2, size, size);
    cv.fill(b, t.field_bg);
    cv.outline(b, if focused { t.accent } else { t.field_border }, 1);
    if checked {
        let (x, y, s) = (b.x as f32, b.y as f32, size as f32);
        let lw = 2.0 * ctx.scale as f32;
        cv.line(x + s * 0.22, y + s * 0.52, x + s * 0.42, y + s * 0.72, lw, t.accent);
        cv.line(x + s * 0.42, y + s * 0.72, x + s * 0.78, y + s * 0.28, lw, t.accent);
    }
    let lr = Rect::new(b.right() + ctx.s(8.0), r.y, r.w - size - ctx.s(8.0), r.h);
    draw_text_in(cv, ctx.fonts, ctx.ui, lr, label, t.text, false);
    if focused {
        cv.fill(Rect::new(lr.x, r.bottom() - ctx.s(3.0), text_width(ctx.fonts, ctx.ui, label).min(lr.w), 1), t.accent);
    }
}

/// Dim the background and draw the dialog frame. Returns the content rect.
fn draw_frame(cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, r: Rect, title: &str) -> Rect {
    let t = ctx.theme;
    cv.blend_fill(ctx.bounds, 0x000000, 110);
    cv.shadow(r, ctx.s(10.0));
    cv.fill(r, t.menu_bg);
    cv.outline(r, t.menu_border, 1);
    let th = ctx.line_h() + ctx.s(16.0);
    let title_r = Rect::new(r.x + 1, r.y + 1, r.w - 2, th);
    cv.fill(title_r, t.bar_bg);
    cv.fill(Rect::new(r.x + 1, title_r.bottom(), r.w - 2, 1), t.separator);
    let pad = ctx.s(14.0);
    draw_text_in(
        cv,
        ctx.fonts,
        ctx.ui,
        Rect::new(title_r.x + pad, title_r.y, title_r.w - 2 * pad, th),
        title,
        t.text,
        false,
    );
    Rect::new(r.x + pad, title_r.bottom() + pad, r.w - 2 * pad, r.h - th - 2 * pad - 1)
}

fn centered(bounds: Rect, w: i32, h: i32) -> Rect {
    let w = w.min(bounds.w - 16).max(10);
    let h = h.min(bounds.h - 16).max(10);
    Rect::new(bounds.x + (bounds.w - w) / 2, bounds.y + (bounds.h - h) / 2, w, h)
}

fn is_key(ev: &KeyEvent, k: NamedKey) -> bool {
    ev.logical_key == Key::Named(k)
}

/// Encoding menu entries grouped by region.
pub fn encoding_items(current: &str, make: fn(String) -> Action) -> Vec<MenuItem> {
    let mut items =
        vec![MenuItem::action("UTF-8", make("UTF-8".into())).checked(current == "UTF-8"), MenuItem::separator()];
    for (en, sv, names) in encoding::GROUPS.iter().skip(1) {
        let group = if lang::swedish() { sv } else { en };
        let contains = names.contains(&current);
        let children = names.iter().map(|n| MenuItem::action(*n, make(n.to_string())).checked(*n == current)).collect();
        let label = if contains { format!("{group}  ({current})") } else { group.to_string() };
        items.push(MenuItem::submenu(label, children).checked(contains));
    }
    items
}

// ---------------------------------------------------------------------------------------------

pub enum Dialog {
    Input(InputDialog),
    FontPicker(FontPicker),
    Settings(Box<SettingsDialog>),
    Remotes(RemoteDialog),
    Voice(VoiceDialog),
    Groups(GroupDialog),
}

impl Dialog {
    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        match self {
            Dialog::Input(d) => d.key(ev, mods),
            Dialog::FontPicker(d) => d.key(ev, mods),
            Dialog::Settings(d) => d.key(ev, mods),
            Dialog::Remotes(d) => d.key(ev, mods),
            Dialog::Voice(d) => d.key(ev, mods),
            Dialog::Groups(d) => d.key(ev, mods),
        }
    }

    pub fn insert_text(&mut self, text: &str) {
        match self {
            Dialog::Input(d) => d.field.insert(text),
            Dialog::FontPicker(d) => d.insert_text(text),
            Dialog::Settings(d) => d.insert_text(text),
            Dialog::Remotes(d) => d.insert_text(text),
            Dialog::Voice(d) => d.insert_text(text),
            Dialog::Groups(d) => d.insert_text(text),
        }
    }

    pub fn press(&mut self, x: f64, y: f64) -> Outcome {
        match self {
            Dialog::Input(d) => d.press(x, y),
            Dialog::FontPicker(d) => d.press(x, y),
            Dialog::Settings(d) => d.press(x, y),
            Dialog::Remotes(d) => d.press(x, y),
            Dialog::Voice(d) => d.press(x, y),
            Dialog::Groups(d) => d.press(x, y),
        }
    }

    pub fn wheel(&mut self, lines: i32) -> Outcome {
        match self {
            Dialog::FontPicker(d) => d.wheel(lines),
            Dialog::Remotes(d) => d.wheel(lines),
            Dialog::Groups(d) => d.wheel(lines),
            _ => Outcome::None,
        }
    }

    pub fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        match self {
            Dialog::Input(d) => d.draw(cv, ctx),
            Dialog::FontPicker(d) => d.draw(cv, ctx),
            Dialog::Settings(d) => d.draw(cv, ctx),
            Dialog::Remotes(d) => d.draw(cv, ctx),
            Dialog::Voice(d) => d.draw(cv, ctx),
            Dialog::Groups(d) => d.draw(cv, ctx),
        }
    }
}
