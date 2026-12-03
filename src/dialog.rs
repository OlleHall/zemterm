//! Modal dialogs drawn inside the window: text input, font picker and settings.

use std::time::Instant;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::actions::{Action, KeyCombo};
use crate::canvas::{Canvas, Rect, draw_text, draw_text_in, elide, text_width};
use crate::config::{
    self, ColorConfig, Config, GroupTab, Language, RemoteHost, TabBarMode, TabBarPosition, TabGroup, UiTheme,
    VoiceConfig,
};
use crate::encoding;
use crate::font::{FontLibrary, SetId};
use crate::lang::{self, tr, trf};
use crate::menu::MenuItem;
use crate::schemes::{self, ColorScheme};
use crate::theme::Theme;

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
            if let Key::Character(c) = &ev.logical_key {
                if c.eq_ignore_ascii_case("a") {
                    self.select_all = true;
                    return true;
                }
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
    draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(title_r.x + pad, title_r.y, title_r.w - 2 * pad, th), title, t.text, false);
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

// ---------------------------------------------------------------------------------------------
// Single line input

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    FontSize,
    RenameTab,
}

pub struct InputDialog {
    kind: InputKind,
    title: String,
    label: String,
    field: TextField,
    error: Option<String>,
    ok_rect: Rect,
    cancel_rect: Rect,
}

impl InputDialog {
    pub fn font_size(current: f32, default: f32) -> InputDialog {
        InputDialog {
            kind: InputKind::FontSize,
            title: tr!("Font Size", "Teckenstorlek").into(),
            label: trf!(
                "Size in points (default {} pt):",
                "Storlek i punkter (standard {} pt):",
                config::fmt_size(default),
            ),
            field: TextField::new(config::fmt_size(current)),
            error: None,
            ok_rect: Rect::default(),
            cancel_rect: Rect::default(),
        }
    }

    pub fn rename_tab(current: &str) -> InputDialog {
        InputDialog {
            kind: InputKind::RenameTab,
            title: tr!("Rename Tab", "Byt namn på flik").into(),
            label: tr!("Tab name (empty = automatic):", "Fliknamn (tomt = automatiskt):").into(),
            field: TextField::new(current),
            error: None,
            ok_rect: Rect::default(),
            cancel_rect: Rect::default(),
        }
    }

    fn submit(&mut self) -> Outcome {
        match self.kind {
            InputKind::FontSize => match config::parse_size(&self.field.text) {
                Some(v) => Outcome::Done(DialogResult::FontSize(v)),
                None => {
                    self.error = Some(trf!(
                        "Enter a number between {} and {}",
                        "Ange ett tal mellan {} och {}",
                        config::MIN_FONT_SIZE,
                        config::MAX_FONT_SIZE
                    ));
                    Outcome::Redraw
                },
            },
            InputKind::RenameTab => Outcome::Done(DialogResult::RenameTab(self.field.text.trim().to_string())),
        }
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        if is_key(ev, NamedKey::Escape) {
            return Outcome::Close;
        }
        if is_key(ev, NamedKey::Enter) {
            return self.submit();
        }
        if self.kind == InputKind::FontSize && !mods.control_key() {
            // Up/Down adjust the size directly.
            let step = if is_key(ev, NamedKey::ArrowUp) {
                1.0
            } else if is_key(ev, NamedKey::ArrowDown) {
                -1.0
            } else {
                0.0
            };
            if step != 0.0 {
                if let Some(v) = config::parse_size(&self.field.text) {
                    let v = (v + step).clamp(config::MIN_FONT_SIZE, config::MAX_FONT_SIZE);
                    self.field = TextField::new(config::fmt_size(v));
                }
                return Outcome::Redraw;
            }
        }
        if self.field.key(ev, mods) {
            self.error = None;
            Outcome::Redraw
        } else {
            Outcome::None
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        if self.ok_rect.contains(x, y) {
            return self.submit();
        }
        if self.cancel_rect.contains(x, y) {
            return Outcome::Close;
        }
        Outcome::None
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let line = ctx.line_h();
        let field_h = line + ctx.s(12.0);
        let btn_h = line + ctx.s(12.0);
        let h = ctx.s(16.0) + line + ctx.s(14.0) * 2 + line + ctx.s(8.0) + field_h + ctx.s(16.0) + line + btn_h + ctx.s(14.0);
        let r = centered(ctx.bounds, ctx.s(420.0), h);
        let title = self.title.clone();
        let c = draw_frame(cv, ctx, r, &title);
        let label = self.label.clone();
        draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, c.y, c.w, line), &label, ctx.theme.text_dim, false);
        let fr = Rect::new(c.x, c.y + line + ctx.s(8.0), c.w, field_h);
        self.field.draw(cv, ctx, fr, true);
        if let Some(err) = self.error.clone() {
            let er = Rect::new(c.x, fr.bottom() + ctx.s(6.0), c.w, line);
            draw_text_in(cv, ctx.fonts, ctx.ui, er, &err, 0xed1515, false);
        }
        let bw = ctx.s(100.0);
        self.ok_rect = Rect::new(c.right() - bw, c.bottom() - btn_h, bw, btn_h);
        self.cancel_rect = Rect::new(self.ok_rect.x - bw - ctx.s(8.0), self.ok_rect.y, bw, btn_h);
        draw_button(cv, ctx, self.cancel_rect, tr!("Cancel", "Avbryt"), false, false);
        draw_button(cv, ctx, self.ok_rect, "OK", true, false);
    }
}

// ---------------------------------------------------------------------------------------------
// Font picker

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PickerPurpose {
    Tab,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerFocus {
    Search,
    Size,
}

pub struct FontPicker {
    purpose: PickerPurpose,
    search: TextField,
    size: TextField,
    focus: PickerFocus,
    mono: Vec<String>,
    all: Vec<String>,
    show_all: bool,
    filtered: Vec<String>,
    selected: usize,
    scroll: usize,
    error: Option<String>,
    list_rect: Rect,
    row_h: i32,
    check_rect: Rect,
    search_rect: Rect,
    size_rect: Rect,
    ok_rect: Rect,
    cancel_rect: Rect,
    last_click: Option<(Instant, usize)>,
}

impl FontPicker {
    pub fn new(purpose: PickerPurpose, fonts: &FontLibrary, family: &str, size: f32) -> FontPicker {
        let mono = fonts.mono_families().to_vec();
        let all = fonts.all_families();
        let show_all = !mono.iter().any(|f| f == family);
        let mut p = FontPicker {
            purpose,
            search: TextField::new(""),
            size: TextField::new(config::fmt_size(size)),
            focus: PickerFocus::Search,
            mono,
            all,
            show_all,
            filtered: Vec::new(),
            selected: 0,
            scroll: 0,
            error: None,
            list_rect: Rect::default(),
            row_h: 1,
            check_rect: Rect::default(),
            search_rect: Rect::default(),
            size_rect: Rect::default(),
            ok_rect: Rect::default(),
            cancel_rect: Rect::default(),
            last_click: None,
        };
        p.refilter(Some(family));
        p.scroll = p.selected.saturating_sub(4);
        p
    }

    fn refilter(&mut self, keep: Option<&str>) {
        let keep = keep.map(str::to_string).or_else(|| self.filtered.get(self.selected).cloned());
        let needle = self.search.text.trim().to_lowercase();
        let src = if self.show_all { &self.all } else { &self.mono };
        self.filtered = src.iter().filter(|f| f.to_lowercase().contains(&needle)).cloned().collect();
        self.selected = keep.and_then(|k| self.filtered.iter().position(|f| *f == k)).unwrap_or(0);
        self.scroll = self.scroll.min(self.filtered.len().saturating_sub(1));
    }

    fn visible_rows(&self) -> usize {
        ((self.list_rect.h - 2) / self.row_h.max(1)).max(1) as usize
    }

    fn ensure_visible(&mut self) {
        let vis = self.visible_rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + vis {
            self.scroll = self.selected + 1 - vis;
        }
    }

    fn submit(&mut self) -> Outcome {
        let Some(family) = self.filtered.get(self.selected).cloned() else {
            self.error = Some(tr!("No font selected", "Inget teckensnitt valt").into());
            return Outcome::Redraw;
        };
        let Some(size) = config::parse_size(&self.size.text) else {
            self.error = Some(tr!("Invalid size", "Ogiltig storlek").into());
            return Outcome::Redraw;
        };
        Outcome::Done(match self.purpose {
            PickerPurpose::Tab => DialogResult::Font { family, size },
            PickerPurpose::Settings => DialogResult::SettingsFont { family, size },
        })
    }

    fn move_sel(&mut self, delta: i32) {
        if self.filtered.is_empty() {
            return;
        }
        let n = self.filtered.len() as i32;
        self.selected = (self.selected as i32 + delta).clamp(0, n - 1) as usize;
        self.ensure_visible();
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        let page = self.visible_rows() as i32;
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Outcome::Close,
            Key::Named(NamedKey::Enter) => return self.submit(),
            Key::Named(NamedKey::Tab) => {
                self.focus = if self.focus == PickerFocus::Search { PickerFocus::Size } else { PickerFocus::Search };
                return Outcome::Redraw;
            },
            Key::Named(NamedKey::ArrowDown) => self.move_sel(1),
            Key::Named(NamedKey::ArrowUp) => self.move_sel(-1),
            Key::Named(NamedKey::PageDown) => self.move_sel(page),
            Key::Named(NamedKey::PageUp) => self.move_sel(-page),
            _ => {
                let consumed = match self.focus {
                    PickerFocus::Search => {
                        let before = self.search.text.clone();
                        let c = self.search.key(ev, mods);
                        if self.search.text != before {
                            self.refilter(None);
                            self.ensure_visible();
                        }
                        c
                    },
                    PickerFocus::Size => self.size.key(ev, mods),
                };
                if !consumed {
                    return Outcome::None;
                }
                self.error = None;
            },
        }
        Outcome::Redraw
    }

    fn insert_text(&mut self, text: &str) {
        match self.focus {
            PickerFocus::Search => {
                self.search.insert(text);
                self.refilter(None);
                self.ensure_visible();
            },
            PickerFocus::Size => self.size.insert(text),
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        if self.ok_rect.contains(x, y) {
            return self.submit();
        }
        if self.cancel_rect.contains(x, y) {
            return Outcome::Close;
        }
        if self.check_rect.contains(x, y) {
            self.show_all = !self.show_all;
            self.refilter(None);
            self.ensure_visible();
            return Outcome::Redraw;
        }
        if self.search_rect.contains(x, y) {
            self.focus = PickerFocus::Search;
            self.search.click_end();
            return Outcome::Redraw;
        }
        if self.size_rect.contains(x, y) {
            self.focus = PickerFocus::Size;
            self.size.click_end();
            return Outcome::Redraw;
        }
        if self.list_rect.contains(x, y) {
            let row = ((y as i32 - self.list_rect.y - 1) / self.row_h.max(1)) as usize + self.scroll;
            if row < self.filtered.len() {
                let double = self
                    .last_click
                    .is_some_and(|(t, r)| r == row && t.elapsed().as_millis() < 400);
                self.selected = row;
                self.last_click = Some((Instant::now(), row));
                if double {
                    return self.submit();
                }
                return Outcome::Redraw;
            }
        }
        Outcome::None
    }

    fn wheel(&mut self, lines: i32) -> Outcome {
        let max = self.filtered.len().saturating_sub(self.visible_rows());
        let new = (self.scroll as i32 - lines).clamp(0, max as i32) as usize;
        if new != self.scroll {
            self.scroll = new;
            return Outcome::Redraw;
        }
        Outcome::None
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let r = centered(ctx.bounds, ctx.s(660.0), ctx.s(560.0));
        let c = draw_frame(cv, ctx, r, tr!("Choose Font", "Välj teckensnitt"));
        let field_h = line + ctx.s(12.0);
        let gap = ctx.s(10.0);

        // Search and size fields.
        let search_label = tr!("Search:", "Sök:");
        let label_w = text_width(ctx.fonts, ctx.ui, search_label) + ctx.s(8.0);
        let size_label = tr!("Size (pt):", "Storlek (pt):");
        let size_label_w = text_width(ctx.fonts, ctx.ui, size_label) + ctx.s(8.0);
        let size_w = ctx.s(70.0);
        draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, c.y, label_w, field_h), search_label, t.text_dim, false);
        self.search_rect = Rect::new(c.x + label_w, c.y, c.w - label_w - size_label_w - size_w - gap, field_h);
        self.size_rect = Rect::new(c.right() - size_w, c.y, size_w, field_h);
        draw_text_in(
            cv,
            ctx.fonts,
            ctx.ui,
            Rect::new(self.size_rect.x - size_label_w, c.y, size_label_w, field_h),
            size_label,
            t.text_dim,
            false,
        );
        self.search.draw(cv, ctx, self.search_rect, self.focus == PickerFocus::Search);
        self.size.draw(cv, ctx, self.size_rect, self.focus == PickerFocus::Size);

        // Bottom: buttons, checkbox, preview.
        let btn_h = line + ctx.s(12.0);
        let bw = ctx.s(100.0);
        self.ok_rect = Rect::new(c.right() - bw, c.bottom() - btn_h, bw, btn_h);
        self.cancel_rect = Rect::new(self.ok_rect.x - bw - ctx.s(8.0), self.ok_rect.y, bw, btn_h);
        draw_button(cv, ctx, self.cancel_rect, tr!("Cancel", "Avbryt"), false, false);
        draw_button(cv, ctx, self.ok_rect, "OK", true, false);
        let check_label = tr!("Show all fonts", "Visa alla teckensnitt");
        self.check_rect = Rect::new(
            c.x,
            self.ok_rect.y,
            ctx.s(26.0) + text_width(ctx.fonts, ctx.ui, check_label),
            btn_h,
        );
        draw_checkbox(cv, ctx, self.check_rect, check_label, self.show_all, false);
        if let Some(err) = self.error.clone() {
            let ew = self.cancel_rect.x - self.check_rect.right() - 2 * gap;
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(self.check_rect.right() + gap, self.ok_rect.y, ew, btn_h), &err, 0xed1515, false);
        }

        let preview_h = ctx.s(90.0);
        let preview = Rect::new(c.x, self.ok_rect.y - gap - preview_h, c.w, preview_h);
        let (term_fg, term_bg) = ctx.term_colors;
        cv.fill(preview, term_bg);
        cv.outline(preview, t.field_border, 1);
        if let (Some(family), Some(size)) =
            (self.filtered.get(self.selected).cloned(), config::parse_size(&self.size.text))
        {
            let set = ctx.fonts.set(&family, size, ctx.scale);
            let (cell_h, baseline) = {
                let f = ctx.fonts.get(set);
                (f.cell_h, f.baseline)
            };
            cv.set_clip(preview.inset(1));
            let samples = ["AaBbCc ÅÄÖ åäö 0O 1lI |!", "{}[]() <= != -> ─│┼╔═╗ ▀▄█"];
            let mut y = preview.y + ctx.s(10.0);
            for s in samples {
                let mut pen = (preview.x + ctx.s(10.0)) as f32;
                for ch in s.chars() {
                    if let Some(g) = ctx.fonts.glyph(set, ch, 0) {
                        cv.glyph(&g, pen.round() as i32 + g.left, y + baseline - g.top, term_fg);
                        pen += g.advance;
                    }
                }
                y += cell_h;
            }
            cv.reset_clip();
        }

        // Family list.
        self.row_h = line + ctx.s(6.0);
        let list_top = self.search_rect.bottom() + gap;
        self.list_rect = Rect::new(c.x, list_top, c.w, preview.y - gap - list_top);
        cv.fill(self.list_rect, t.field_bg);
        cv.outline(self.list_rect, t.field_border, 1);
        let vis = self.visible_rows();
        self.ensure_visible();
        cv.set_clip(self.list_rect.inset(1));
        if self.filtered.is_empty() {
            let r = Rect::new(self.list_rect.x + ctx.s(8.0), self.list_rect.y + 1, self.list_rect.w, self.row_h);
            draw_text_in(cv, ctx.fonts, ctx.ui, r, tr!("No fonts match", "Inga teckensnitt matchar"), t.text_dim, false);
        }
        for (row, idx) in (self.scroll..self.filtered.len().min(self.scroll + vis)).enumerate() {
            let rr = Rect::new(
                self.list_rect.x + 1,
                self.list_rect.y + 1 + row as i32 * self.row_h,
                self.list_rect.w - 2,
                self.row_h,
            );
            if idx == self.selected {
                cv.fill(rr, t.hover_bg);
            }
            let name = self.filtered[idx].clone();
            let tr = Rect::new(rr.x + ctx.s(8.0), rr.y, rr.w - ctx.s(16.0), rr.h);
            draw_text_in(cv, ctx.fonts, ctx.ui, tr, &name, t.text, false);
        }
        cv.reset_clip();
        if self.filtered.len() > vis {
            let total = self.filtered.len() as f32;
            let track = Rect::new(self.list_rect.right() - 5, self.list_rect.y + 2, 3, self.list_rect.h - 4);
            let th = ((vis as f32 / total) * track.h as f32).max(16.0) as i32;
            let ty = track.y + ((self.scroll as f32 / total) * track.h as f32) as i32;
            cv.fill(Rect::new(track.x, ty, track.w, th.min(track.bottom() - ty)), t.scrollbar_thumb);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Settings

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Font,
    Size,
    SizeDown,
    SizeUp,
    Scheme,
    Encoding,
    Shell,
    Scrollback,
    TabBar,
    TabPos,
    Theme,
    Language,
    Scrollbar,
    BoldBright,
    RootTabs,
    Remotes,
    Voice,
    Cancel,
    Save,
}

const FOCUS_ORDER: [Hit; 17] = [
    Hit::Font,
    Hit::Size,
    Hit::Scheme,
    Hit::Encoding,
    Hit::Shell,
    Hit::Scrollback,
    Hit::TabBar,
    Hit::TabPos,
    Hit::Theme,
    Hit::Language,
    Hit::Scrollbar,
    Hit::BoldBright,
    Hit::RootTabs,
    Hit::Remotes,
    Hit::Voice,
    Hit::Cancel,
    Hit::Save,
];

pub struct SettingsDialog {
    title: String,
    cfg: Config,
    family: String,
    size: TextField,
    shell: TextField,
    scrollback: TextField,
    schemes: Vec<ColorScheme>,
    focus: Hit,
    rects: Vec<(Hit, Rect)>,
    error: Option<String>,
}

impl SettingsDialog {
    /// `profile` names the host of a `--connect` window, whose own profile is edited.
    pub fn new(cfg: &Config, fonts: &FontLibrary, profile: Option<&str>) -> SettingsDialog {
        SettingsDialog {
            title: match profile {
                Some(p) => trf!("Settings – profile of {p}", "Inställningar – profil för {p}"),
                None => tr!("Settings – default profile", "Inställningar – standardprofil").into(),
            },
            family: fonts.resolve_family(&cfg.font_family),
            size: TextField::new(config::fmt_size(cfg.font_size)),
            shell: TextField::new(cfg.shell.clone()),
            scrollback: TextField::new(cfg.scrollback_lines.to_string()),
            schemes: schemes::all(),
            cfg: cfg.clone(),
            focus: Hit::Font,
            rects: Vec::new(),
            error: None,
        }
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn size(&self) -> f32 {
        config::parse_size(&self.size.text).unwrap_or(self.cfg.font_size)
    }

    pub fn set_font(&mut self, family: String, size: f32) {
        self.family = family;
        self.size = TextField::new(config::fmt_size(size));
    }

    pub fn set_encoding(&mut self, name: &str) {
        self.cfg.encoding = name.to_string();
    }

    pub fn set_tab_bar(&mut self, mode: TabBarMode) {
        self.cfg.tab_bar = mode;
    }

    pub fn set_tab_pos(&mut self, pos: TabBarPosition) {
        self.cfg.tab_bar_position = pos;
    }

    pub fn set_ui_theme(&mut self, theme: UiTheme) {
        self.cfg.ui_theme = theme;
    }

    pub fn set_language(&mut self, language: Language) {
        self.cfg.language = language;
    }

    pub fn set_scheme(&mut self, index: usize) {
        if let Some(s) = self.schemes.get(index) {
            self.cfg.colors.set_scheme(s);
        }
    }

    fn field(&mut self, hit: Hit) -> Option<&mut TextField> {
        match hit {
            Hit::Size => Some(&mut self.size),
            Hit::Shell => Some(&mut self.shell),
            Hit::Scrollback => Some(&mut self.scrollback),
            _ => None,
        }
    }

    fn rect(&self, hit: Hit) -> Rect {
        self.rects.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r).unwrap_or_default()
    }

    fn submit(&mut self) -> Outcome {
        let Some(size) = config::parse_size(&self.size.text) else {
            self.error = Some(trf!(
                "The size must be between {} and {}",
                "Storleken måste vara mellan {} och {}",
                config::MIN_FONT_SIZE,
                config::MAX_FONT_SIZE
            ));
            self.focus = Hit::Size;
            return Outcome::Redraw;
        };
        let Some(scrollback) =
            self.scrollback.text.trim().parse::<usize>().ok().filter(|v| *v <= 1_000_000)
        else {
            self.error = Some(tr!("The scrollback must be 0–1000000 lines", "Historiken måste vara 0–1000000 rader").into());
            self.focus = Hit::Scrollback;
            return Outcome::Redraw;
        };
        let mut cfg = self.cfg.clone();
        cfg.font_family = self.family.clone();
        cfg.font_size = size;
        cfg.shell = self.shell.text.trim().to_string();
        cfg.scrollback_lines = scrollback;
        Outcome::Done(DialogResult::Settings(Box::new(cfg)))
    }

    fn encoding_menu(&self) -> Vec<MenuItem> {
        encoding_items(&self.cfg.encoding, Action::SettingsEncoding)
    }

    fn tab_bar_menu(&self) -> Vec<MenuItem> {
        TabBarMode::ALL
            .iter()
            .map(|m| MenuItem::action(m.label(), Action::SettingsTabBar(*m)).checked(*m == self.cfg.tab_bar))
            .collect()
    }

    fn tab_pos_menu(&self) -> Vec<MenuItem> {
        TabBarPosition::ALL
            .iter()
            .map(|p| MenuItem::action(p.label(), Action::SettingsTabPos(*p)).checked(*p == self.cfg.tab_bar_position))
            .collect()
    }

    fn theme_menu(&self) -> Vec<MenuItem> {
        UiTheme::ALL
            .iter()
            .map(|t| MenuItem::action(t.label(), Action::SettingsTheme(*t)).checked(*t == self.cfg.ui_theme))
            .collect()
    }

    fn language_menu(&self) -> Vec<MenuItem> {
        Language::ALL
            .iter()
            .map(|l| MenuItem::action(l.label(), Action::SettingsLanguage(*l)).checked(*l == self.cfg.language))
            .collect()
    }

    fn scheme_menu(&self) -> Vec<MenuItem> {
        let current = self.cfg.colors.scheme(&self.schemes);
        let mut items = Vec::new();
        if current.is_none() {
            items.push(MenuItem::action(tr!("Custom colors", "Egna färger"), Action::None).checked(true).enabled(false));
            items.push(MenuItem::separator());
        }
        items.extend(self.schemes.iter().enumerate().map(|(i, s)| {
            MenuItem::action(s.name.as_ref(), Action::SettingsScheme(i)).checked(current == Some(s))
        }));
        items
    }

    fn activate(&mut self, hit: Hit) -> Outcome {
        self.focus = hit;
        match hit {
            Hit::TabPos => Outcome::Dropdown(self.tab_pos_menu(), self.rect(hit)),
            Hit::Theme => Outcome::Dropdown(self.theme_menu(), self.rect(hit)),
            Hit::Language => Outcome::Dropdown(self.language_menu(), self.rect(hit)),
            Hit::Scheme => Outcome::Dropdown(self.scheme_menu(), self.rect(hit)),
            Hit::Font => Outcome::OpenFontPicker,
            Hit::Encoding => Outcome::Dropdown(self.encoding_menu(), self.rect(hit)),
            Hit::TabBar => Outcome::Dropdown(self.tab_bar_menu(), self.rect(hit)),
            Hit::Scrollbar => {
                self.cfg.show_scrollbar = !self.cfg.show_scrollbar;
                Outcome::Redraw
            },
            Hit::BoldBright => {
                self.cfg.bold_is_bright = !self.cfg.bold_is_bright;
                Outcome::Redraw
            },
            Hit::RootTabs => {
                self.cfg.highlight_root = !self.cfg.highlight_root;
                Outcome::Redraw
            },
            Hit::SizeDown | Hit::SizeUp => {
                let step = if hit == Hit::SizeUp { 1.0 } else { -1.0 };
                let v = (self.size() + step).clamp(config::MIN_FONT_SIZE, config::MAX_FONT_SIZE);
                self.size = TextField::new(config::fmt_size(v));
                self.focus = Hit::Size;
                Outcome::Redraw
            },
            Hit::Remotes => Outcome::OpenRemotes,
            Hit::Voice => Outcome::OpenVoice,
            Hit::Cancel => Outcome::Close,
            Hit::Save => self.submit(),
            Hit::Size | Hit::Shell | Hit::Scrollback => {
                if let Some(f) = self.field(hit) {
                    f.click_end();
                }
                Outcome::Redraw
            },
        }
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        let pos = FOCUS_ORDER.iter().position(|h| *h == self.focus).unwrap_or(0);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Outcome::Close,
            Key::Named(NamedKey::Tab) => {
                let n = FOCUS_ORDER.len();
                let next = if mods.shift_key() { (pos + n - 1) % n } else { (pos + 1) % n };
                self.focus = FOCUS_ORDER[next];
                return Outcome::Redraw;
            },
            Key::Named(NamedKey::Enter) => {
                return match self.focus {
                    Hit::Font
                    | Hit::Scheme
                    | Hit::Encoding
                    | Hit::TabBar
                    | Hit::TabPos
                    | Hit::Theme
                    | Hit::Language
                    | Hit::Scrollbar
                    | Hit::BoldBright
                    | Hit::RootTabs
                    | Hit::Remotes
                    | Hit::Voice
                    | Hit::Cancel => {
                        self.activate(self.focus)
                    },
                    _ => self.submit(),
                };
            },
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown) if self.focus == Hit::Size => {
                let hit = if is_key(ev, NamedKey::ArrowUp) { Hit::SizeUp } else { Hit::SizeDown };
                return self.activate(hit);
            },
            _ => {},
        }
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            if f.key(ev, mods) {
                self.error = None;
                return Outcome::Redraw;
            }
            return Outcome::None;
        }
        if is_key(ev, NamedKey::Space) {
            return self.activate(focus);
        }
        Outcome::None
    }

    fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        let hit = self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h);
        match hit {
            Some(h) => self.activate(h),
            None => Outcome::None,
        }
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let row_h = line + ctx.s(14.0);
        let gap = ctx.s(8.0);
        let rows = 11;
        let h = (line + ctx.s(16.0)) + ctx.s(14.0) * 2 + rows * (row_h + gap) + line * 2 + ctx.s(20.0) + row_h;
        let r = centered(ctx.bounds, ctx.s(600.0), h);
        let title = self.title.clone();
        let c = draw_frame(cv, ctx, r, &title);
        self.rects.clear();

        let label_w = ctx.s(170.0).min(c.w / 2);
        let ctrl_x = c.x + label_w;
        let ctrl_w = c.w - label_w;
        let mut y = c.y;
        let label = |cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, y: i32, s: &str| {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y, label_w - gap, row_h), s, ctx.theme.text_dim, false);
        };

        // Font family.
        label(cv, ctx, y, tr!("Font", "Teckensnitt"));
        let fr = Rect::new(ctrl_x, y, ctrl_w, row_h);
        let fam = self.family.clone();
        draw_dropdown(cv, ctx, fr, &fam, self.focus == Hit::Font);
        self.rects.push((Hit::Font, fr));
        y += row_h + gap;

        // Size with -/+ buttons.
        label(cv, ctx, y, tr!("Size (pt)", "Storlek (pt)"));
        let sw = ctx.s(80.0);
        let sr = Rect::new(ctrl_x, y, sw, row_h);
        let focus = self.focus;
        self.size.draw(cv, ctx, sr, focus == Hit::Size);
        let bw = row_h;
        let dr = Rect::new(sr.right() + gap, y, bw, row_h);
        let ur = Rect::new(dr.right() + ctx.s(4.0), y, bw, row_h);
        draw_button(cv, ctx, dr, "−", false, false);
        draw_button(cv, ctx, ur, "+", false, false);
        self.rects.push((Hit::Size, sr));
        self.rects.push((Hit::SizeDown, dr));
        self.rects.push((Hit::SizeUp, ur));
        y += row_h + gap;

        // Color scheme with a preview of its colors.
        label(cv, ctx, y, tr!("Color scheme", "Färgschema"));
        let scr = Rect::new(ctrl_x, y, ctrl_w.min(ctx.s(220.0)), row_h);
        let custom = tr!("Custom colors", "Egna färger");
        let name = self.cfg.colors.scheme(&self.schemes).map_or(custom.into(), |s| s.name.to_string());
        draw_dropdown(cv, ctx, scr, &name, focus == Hit::Scheme);
        self.rects.push((Hit::Scheme, scr));
        let pr = Rect::new(scr.right() + gap, y, ctrl_x + ctrl_w - scr.right() - gap, row_h);
        if pr.w > ctx.s(60.0) {
            draw_color_preview(cv, ctx, pr, &self.cfg.colors);
        }
        y += row_h + gap;

        // Encoding.
        label(cv, ctx, y, tr!("Encoding", "Teckenkodning"));
        let er = Rect::new(ctrl_x, y, ctrl_w.min(ctx.s(260.0)), row_h);
        let enc = self.cfg.encoding.clone();
        draw_dropdown(cv, ctx, er, &enc, focus == Hit::Encoding);
        self.rects.push((Hit::Encoding, er));
        y += row_h + gap;

        // Shell.
        label(cv, ctx, y, tr!("Shell (empty = $SHELL)", "Skal (tomt = $SHELL)"));
        let shr = Rect::new(ctrl_x, y, ctrl_w, row_h);
        self.shell.draw(cv, ctx, shr, focus == Hit::Shell);
        self.rects.push((Hit::Shell, shr));
        y += row_h + gap;

        // Scrollback.
        label(cv, ctx, y, tr!("Scrollback (lines)", "Historik (rader)"));
        let hr = Rect::new(ctrl_x, y, ctx.s(120.0), row_h);
        self.scrollback.draw(cv, ctx, hr, focus == Hit::Scrollback);
        self.rects.push((Hit::Scrollback, hr));
        y += row_h + gap;

        // Tab bar: when it is shown, and where.
        label(cv, ctx, y, tr!("Tab bar", "Flikrad"));
        let half = (ctrl_w - gap) / 2;
        let tr = Rect::new(ctrl_x, y, half, row_h);
        draw_dropdown(cv, ctx, tr, self.cfg.tab_bar.label(), focus == Hit::TabBar);
        self.rects.push((Hit::TabBar, tr));
        let pr = Rect::new(ctrl_x + half + gap, y, ctrl_w - half - gap, row_h);
        draw_dropdown(cv, ctx, pr, self.cfg.tab_bar_position.label(), focus == Hit::TabPos);
        self.rects.push((Hit::TabPos, pr));
        y += row_h + gap;

        // Light/dark chrome.
        label(cv, ctx, y, tr!("Appearance", "Utseende"));
        let thr = Rect::new(ctrl_x, y, ctrl_w.min(ctx.s(260.0)), row_h);
        let thl = self.cfg.ui_theme.label();
        draw_dropdown(cv, ctx, thr, thl, focus == Hit::Theme);
        self.rects.push((Hit::Theme, thr));
        y += row_h + gap;

        // Language.
        label(cv, ctx, y, tr!("Language", "Språk"));
        let lr = Rect::new(ctrl_x, y, ctrl_w.min(ctx.s(260.0)), row_h);
        draw_dropdown(cv, ctx, lr, self.cfg.language.label(), focus == Hit::Language);
        self.rects.push((Hit::Language, lr));
        y += row_h + gap;

        // Checkboxes, the two short ones side by side.
        let half = ctrl_w / 2;
        let cr = Rect::new(ctrl_x, y, half - gap, row_h);
        draw_checkbox(cv, ctx, cr, tr!("Show scrollbar", "Visa rullningslist"), self.cfg.show_scrollbar, focus == Hit::Scrollbar);
        self.rects.push((Hit::Scrollbar, cr));
        let br = Rect::new(ctrl_x + half, y, ctrl_w - half, row_h);
        let bold = tr!("Bold text in bright colors", "Fet text i ljusa färger");
        draw_checkbox(cv, ctx, br, bold, self.cfg.bold_is_bright, focus == Hit::BoldBright);
        self.rects.push((Hit::BoldBright, br));
        y += row_h + gap;
        let rr = Rect::new(ctrl_x, y, ctrl_w, row_h);
        let root = tr!("Red tab when it runs as root", "Röd flik när den kör som root");
        draw_checkbox(cv, ctx, rr, root, self.cfg.highlight_root, focus == Hit::RootTabs);
        self.rects.push((Hit::RootTabs, rr));
        y += row_h + gap;

        // Info text.
        let info = trf!("Colors and shortcuts: {}", "Färger och kortkommandon: {}", Config::path().display());
        let info = elide(ctx.fonts, ctx.ui, &info, c.w);
        draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y, c.w, line), &info, t.text_disabled, false);
        if let Some(err) = self.error.clone() {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y + line + ctx.s(4.0), c.w, line), &err, 0xed1515, false);
        }

        // Buttons.
        let bw = ctx.s(110.0);
        let save = Rect::new(c.right() - bw, c.bottom() - row_h, bw, row_h);
        let cancel = Rect::new(save.x - bw - gap, save.y, bw, row_h);
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == Hit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == Hit::Save);
        self.rects.push((Hit::Cancel, cancel));
        self.rects.push((Hit::Save, save));
        let room = cancel.x - gap - c.x;
        let remotes = Rect::new(c.x, save.y, ctx.s(170.0).min((room - gap) / 2), row_h);
        draw_button(cv, ctx, remotes, tr!("Remote Connections…", "Fjärranslutningar…"), false, focus == Hit::Remotes);
        self.rects.push((Hit::Remotes, remotes));
        let voice = Rect::new(remotes.right() + gap, save.y, ctx.s(140.0).min(room - remotes.w - gap), row_h);
        draw_button(cv, ctx, voice, tr!("Speech to Text…", "Tal till text…"), false, focus == Hit::Voice);
        self.rects.push((Hit::Voice, voice));
    }
}

// ---------------------------------------------------------------------------------------------
// Remote hosts

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RHit {
    List,
    Add,
    Remove,
    Name,
    Host,
    Args,
    Cancel,
    Save,
}

const REMOTE_FOCUS: [RHit; 8] =
    [RHit::List, RHit::Add, RHit::Remove, RHit::Name, RHit::Host, RHit::Args, RHit::Cancel, RHit::Save];
const REMOTE_ROWS: usize = 6;

/// The hosts of the "New Remote Tab" menus: a list, and fields for the selected host.
pub struct RemoteDialog {
    hosts: Vec<RemoteHost>,
    selected: usize,
    name: TextField,
    host: TextField,
    args: TextField,
    focus: RHit,
    scroll: usize,
    list_rect: Rect,
    row_h: i32,
    rects: Vec<(RHit, Rect)>,
    error: Option<String>,
}

impl RemoteDialog {
    pub fn new(hosts: &[RemoteHost]) -> RemoteDialog {
        let mut d = RemoteDialog {
            hosts: hosts.to_vec(),
            selected: 0,
            name: TextField::new(""),
            host: TextField::new(""),
            args: TextField::new(""),
            focus: RHit::List,
            scroll: 0,
            list_rect: Rect::default(),
            row_h: 1,
            rects: Vec::new(),
            error: None,
        };
        if d.hosts.is_empty() {
            d.add();
        } else {
            d.load();
        }
        d
    }

    /// Show the selected host in the fields.
    fn load(&mut self) {
        let h = self.hosts.get(self.selected).cloned().unwrap_or_default();
        self.name = TextField::new(h.name);
        self.host = TextField::new(h.host);
        self.args = TextField::new(h.ssh_args);
    }

    /// Copy the fields back to the selected host.
    fn store(&mut self) {
        if let Some(h) = self.hosts.get_mut(self.selected) {
            h.name = self.name.text.clone();
            h.host = self.host.text.clone();
            h.ssh_args = self.args.text.clone();
        }
    }

    fn select(&mut self, i: usize) {
        if i < self.hosts.len() && i != self.selected {
            self.selected = i;
            self.load();
        }
        self.scroll = self.scroll.min(self.selected).max((self.selected + 1).saturating_sub(REMOTE_ROWS));
    }

    fn add(&mut self) {
        self.hosts.push(RemoteHost::default());
        self.selected = usize::MAX;
        self.select(self.hosts.len() - 1);
        self.focus = RHit::Host;
        self.host.click_end();
    }

    fn remove(&mut self) {
        if self.selected < self.hosts.len() {
            self.hosts.remove(self.selected);
            self.selected = self.selected.min(self.hosts.len().saturating_sub(1));
            self.load();
            self.scroll = self.scroll.min(self.hosts.len().saturating_sub(REMOTE_ROWS));
        }
        self.error = None;
    }

    fn field(&mut self, hit: RHit) -> Option<&mut TextField> {
        if self.hosts.is_empty() {
            return None;
        }
        match hit {
            RHit::Name => Some(&mut self.name),
            RHit::Host => Some(&mut self.host),
            RHit::Args => Some(&mut self.args),
            _ => None,
        }
    }

    fn submit(&mut self) -> Outcome {
        self.store();
        for (i, h) in self.hosts.iter().enumerate() {
            let problem = if h.host.trim().is_empty() {
                Some(tr!("Enter a destination, e.g. root@server", "Ange ett mål, t.ex. root@server"))
            } else if h.host.trim().contains(char::is_whitespace) {
                Some(tr!(
                    "The destination cannot contain spaces; options go in the field below",
                    "Målet får inte innehålla mellanslag, flaggor skrivs i fältet under"
                ))
            } else {
                None
            };
            if let Some(p) = problem {
                self.error = Some(p.into());
                self.select(i);
                self.focus = RHit::Host;
                return Outcome::Redraw;
            }
        }
        let hosts = self
            .hosts
            .iter()
            .map(|h| RemoteHost { name: h.name.trim().into(), host: h.host.trim().into(), ssh_args: h.ssh_args.trim().into() })
            .collect();
        Outcome::Done(DialogResult::Remotes(hosts))
    }

    fn activate(&mut self, hit: RHit) -> Outcome {
        self.focus = hit;
        match hit {
            RHit::Add => {
                self.store();
                self.add();
            },
            RHit::Remove => self.remove(),
            RHit::Cancel => return Outcome::Close,
            RHit::Save => return self.submit(),
            RHit::Name | RHit::Host | RHit::Args => {
                if let Some(f) = self.field(hit) {
                    f.click_end();
                }
            },
            RHit::List => {},
        }
        Outcome::Redraw
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        let pos = REMOTE_FOCUS.iter().position(|h| *h == self.focus).unwrap_or(0);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Outcome::Close,
            Key::Named(NamedKey::Tab) => {
                let n = REMOTE_FOCUS.len();
                self.focus = REMOTE_FOCUS[if mods.shift_key() { (pos + n - 1) % n } else { (pos + 1) % n }];
                return Outcome::Redraw;
            },
            Key::Named(NamedKey::Enter) => {
                return match self.focus {
                    RHit::Add | RHit::Remove | RHit::Cancel => self.activate(self.focus),
                    _ => self.submit(),
                };
            },
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if self.focus == RHit::List => {
                self.store();
                let i = if is_key(ev, NamedKey::ArrowUp) { self.selected.saturating_sub(1) } else { self.selected + 1 };
                self.select(i);
                return Outcome::Redraw;
            },
            _ => {},
        }
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            if f.key(ev, mods) {
                self.store();
                self.error = None;
                return Outcome::Redraw;
            }
            return Outcome::None;
        }
        if is_key(ev, NamedKey::Space) {
            return self.activate(focus);
        }
        Outcome::None
    }

    fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
            self.store();
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        if self.list_rect.contains(x, y) {
            self.store();
            self.focus = RHit::List;
            let row = ((y as i32 - self.list_rect.y - 1) / self.row_h.max(1)) as usize + self.scroll;
            self.select(row);
            return Outcome::Redraw;
        }
        match self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h) {
            Some(h) => self.activate(h),
            None => Outcome::None,
        }
    }

    fn wheel(&mut self, lines: i32) -> Outcome {
        let max = self.hosts.len().saturating_sub(REMOTE_ROWS) as i32;
        let new = (self.scroll as i32 - lines).clamp(0, max) as usize;
        if new == self.scroll {
            return Outcome::None;
        }
        self.scroll = new;
        Outcome::Redraw
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let row_h = line + ctx.s(14.0);
        let gap = ctx.s(8.0);
        self.row_h = line + ctx.s(8.0);
        let list_h = REMOTE_ROWS as i32 * self.row_h + 2;
        let h = (line + ctx.s(16.0)) + ctx.s(14.0) * 2 + list_h + gap + 3 * (row_h + gap) + 3 * line + ctx.s(16.0) + row_h;
        let r = centered(ctx.bounds, ctx.s(600.0), h);
        let c = draw_frame(cv, ctx, r, tr!("Remote Connections", "Fjärranslutningar"));
        self.rects.clear();
        let focus = self.focus;

        // Host list with the add/remove buttons beside it.
        let bw = ctx.s(120.0);
        self.list_rect = Rect::new(c.x, c.y, c.w - bw - gap, list_h);
        cv.fill(self.list_rect, t.field_bg);
        cv.outline(self.list_rect, if focus == RHit::List { t.accent } else { t.field_border }, 1);
        cv.set_clip(self.list_rect.inset(1));
        if self.hosts.is_empty() {
            let er = Rect::new(self.list_rect.x + ctx.s(8.0), self.list_rect.y + 1, self.list_rect.w, self.row_h);
            let empty = tr!("No hosts, press Add", "Inga hostar, tryck Lägg till");
            draw_text_in(cv, ctx.fonts, ctx.ui, er, empty, t.text_dim, false);
        }
        for (row, i) in (self.scroll..self.hosts.len().min(self.scroll + REMOTE_ROWS)).enumerate() {
            let rr = Rect::new(self.list_rect.x + 1, self.list_rect.y + 1 + row as i32 * self.row_h, self.list_rect.w - 2, self.row_h);
            if i == self.selected {
                cv.fill(rr, t.hover_bg);
            }
            let h = &self.hosts[i];
            let label = if h.label().is_empty() { tr!("(new destination)", "(nytt mål)") } else { h.label() };
            let tr = Rect::new(rr.x + ctx.s(8.0), rr.y, rr.w - ctx.s(16.0), rr.h);
            let w = draw_text_in(cv, ctx.fonts, ctx.ui, tr, label, t.text, false);
            if !h.name.trim().is_empty() {
                let detail = format!("{} {}", h.host.trim(), h.ssh_args.trim());
                let dr = Rect::new(tr.x + w + ctx.s(14.0), rr.y, tr.right() - tr.x - w - ctx.s(14.0), rr.h);
                if dr.w > 0 {
                    draw_text_in(cv, ctx.fonts, ctx.ui, dr, detail.trim(), t.text_dim, false);
                }
            }
        }
        cv.reset_clip();
        let add = Rect::new(self.list_rect.right() + gap, c.y, bw, row_h);
        let remove = Rect::new(add.x, add.bottom() + gap, bw, row_h);
        draw_button(cv, ctx, add, tr!("Add", "Lägg till"), false, focus == RHit::Add);
        draw_button(cv, ctx, remove, tr!("Remove", "Ta bort"), false, focus == RHit::Remove);
        self.rects.push((RHit::Add, add));
        if !self.hosts.is_empty() {
            self.rects.push((RHit::Remove, remove));
        }

        // Fields of the selected host.
        let label_w = ctx.s(170.0).min(c.w / 2);
        let mut y = self.list_rect.bottom() + gap * 2;
        let fields = [
            (RHit::Name, tr!("Name in the menu", "Namn i menyn"), tr!("empty = the destination", "tomt = målet")),
            (RHit::Host, tr!("Destination", "Mål"), tr!("e.g. root@janeway", "t.ex. root@janeway")),
            (RHit::Args, tr!("Extra ssh options", "Extra ssh-flaggor"), tr!("e.g. -p 2222", "t.ex. -p 2222")),
        ];
        for (hit, label, hint) in fields {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y, label_w - gap, row_h), label, t.text_dim, false);
            let fr = Rect::new(c.x + label_w, y, c.w - label_w, row_h);
            let enabled = !self.hosts.is_empty();
            let field = match hit {
                RHit::Name => &self.name,
                RHit::Host => &self.host,
                _ => &self.args,
            };
            field.draw(cv, ctx, fr, focus == hit && enabled);
            if field.text.is_empty() && !(focus == hit && enabled) {
                let hr = Rect::new(fr.x + ctx.s(6.0), fr.y, fr.w - ctx.s(12.0), fr.h);
                draw_text_in(cv, ctx.fonts, ctx.ui, hr, hint, t.text_disabled, false);
            }
            if enabled {
                self.rects.push((hit, fr));
            }
            y += row_h + gap;
        }

        let info = [
            tr!(
                "The tmux sessions are fetched with ssh -o BatchMode=yes when the host's menu opens,",
                "tmux-sessionerna hämtas med ssh -o BatchMode=yes när hostens meny öppnas,"
            ),
            tr!(
                "so the login must work without a password (a key or ssh-agent).",
                "så inloggningen måste fungera utan lösenord (nyckel eller ssh-agent)."
            ),
        ];
        for (i, text) in info.iter().enumerate() {
            let ir = Rect::new(c.x, y + i as i32 * line, c.w, line);
            draw_text_in(cv, ctx.fonts, ctx.ui, ir, text, t.text_disabled, false);
        }
        if let Some(err) = self.error.clone() {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y + 2 * line + ctx.s(4.0), c.w, line), &err, 0xed1515, false);
        }

        let bw = ctx.s(110.0);
        let save = Rect::new(c.right() - bw, c.bottom() - row_h, bw, row_h);
        let cancel = Rect::new(save.x - bw - gap, save.y, bw, row_h);
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == RHit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == RHit::Save);
        self.rects.push((RHit::Cancel, cancel));
        self.rects.push((RHit::Save, save));
    }
}

// ---------------------------------------------------------------------------------------------
// Voice mode

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VHit {
    Whisper,
    Llm,
    Model,
    Ssh,
    Device,
    Threshold,
    Shortcut,
    AutoEnter,
    Cancel,
    Save,
}

const VOICE_FOCUS: [VHit; 10] = [
    VHit::Whisper,
    VHit::Llm,
    VHit::Model,
    VHit::Ssh,
    VHit::Device,
    VHit::Threshold,
    VHit::Shortcut,
    VHit::AutoEnter,
    VHit::Cancel,
    VHit::Save,
];

/// Settings of voice mode: the servers, where to record, and the shortcut.
pub struct VoiceDialog {
    whisper: TextField,
    llm: TextField,
    model: TextField,
    ssh: TextField,
    device: TextField,
    threshold: TextField,
    shortcut: String,
    /// Waiting for the keys of a new shortcut.
    capturing: bool,
    auto_enter: bool,
    focus: VHit,
    rects: Vec<(VHit, Rect)>,
    error: Option<String>,
}

/// Why a server URL can not be used, if it can not.
fn url_problem(url: &str, what: &str) -> Option<String> {
    let url = url.trim();
    if url.starts_with("https://") {
        Some(trf!("{what}: https is not supported, use http://", "{what}: https stöds inte, använd http://"))
    } else if !url.starts_with("http://") || url.len() <= "http://".len() {
        Some(trf!("{what} must start with http://", "{what} måste börja med http://"))
    } else {
        None
    }
}

impl VoiceDialog {
    pub fn new(v: &VoiceConfig) -> VoiceDialog {
        VoiceDialog {
            whisper: TextField::new(v.whisper_url.clone()),
            llm: TextField::new(v.llm_url.clone()),
            model: TextField::new(v.llm_model.clone()),
            ssh: TextField::new(v.ssh_host.clone()),
            device: TextField::new(v.audio_device.clone()),
            threshold: TextField::new(v.threshold.to_string()),
            shortcut: v.shortcut.clone(),
            capturing: false,
            auto_enter: v.auto_enter,
            focus: VHit::Whisper,
            rects: Vec::new(),
            error: None,
        }
    }

    fn field(&mut self, hit: VHit) -> Option<&mut TextField> {
        match hit {
            VHit::Whisper => Some(&mut self.whisper),
            VHit::Llm => Some(&mut self.llm),
            VHit::Model => Some(&mut self.model),
            VHit::Ssh => Some(&mut self.ssh),
            VHit::Device => Some(&mut self.device),
            VHit::Threshold => Some(&mut self.threshold),
            _ => None,
        }
    }

    fn fail(&mut self, hit: VHit, message: String) -> Outcome {
        self.error = Some(message);
        self.focus = hit;
        Outcome::Redraw
    }

    fn submit(&mut self) -> Outcome {
        if let Some(p) = url_problem(&self.whisper.text, tr!("Whisper URL", "Whisper-URL")) {
            return self.fail(VHit::Whisper, p);
        }
        if !self.llm.text.trim().is_empty()
            && let Some(p) = url_problem(&self.llm.text, tr!("LLM URL", "LLM-URL"))
        {
            return self.fail(VHit::Llm, p);
        }
        let range = config::MIN_THRESHOLD..=config::MAX_THRESHOLD;
        let Some(threshold) = self.threshold.text.trim().parse::<u32>().ok().filter(|t| range.contains(t)) else {
            let msg = trf!(
                "The speech threshold must be {}–{}",
                "Taltröskeln måste vara {}–{}",
                config::MIN_THRESHOLD,
                config::MAX_THRESHOLD
            );
            return self.fail(VHit::Threshold, msg);
        };
        Outcome::Done(DialogResult::Voice(VoiceConfig {
            whisper_url: self.whisper.text.trim().into(),
            llm_url: self.llm.text.trim().into(),
            llm_model: self.model.text.trim().into(),
            ssh_host: self.ssh.text.trim().into(),
            audio_device: self.device.text.trim().into(),
            threshold,
            auto_enter: self.auto_enter,
            shortcut: self.shortcut.clone(),
        }))
    }

    fn activate(&mut self, hit: VHit) -> Outcome {
        self.focus = hit;
        self.capturing = false;
        match hit {
            VHit::Shortcut => self.capturing = true,
            VHit::AutoEnter => self.auto_enter = !self.auto_enter,
            VHit::Cancel => return Outcome::Close,
            VHit::Save => return self.submit(),
            _ => {
                if let Some(f) = self.field(hit) {
                    f.click_end();
                }
            },
        }
        Outcome::Redraw
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        if self.capturing {
            let plain = !(mods.control_key() || mods.alt_key() || mods.super_key());
            match &ev.logical_key {
                Key::Named(NamedKey::Escape) => self.capturing = false,
                Key::Named(NamedKey::Backspace | NamedKey::Delete) if plain => {
                    self.shortcut.clear();
                    self.capturing = false;
                },
                _ => {
                    if let Some(combo) = KeyCombo::from_event(ev, mods) {
                        self.shortcut = combo.label();
                        self.capturing = false;
                    }
                },
            }
            return Outcome::Redraw;
        }
        let pos = VOICE_FOCUS.iter().position(|h| *h == self.focus).unwrap_or(0);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Outcome::Close,
            Key::Named(NamedKey::Tab) => {
                let n = VOICE_FOCUS.len();
                self.focus = VOICE_FOCUS[if mods.shift_key() { (pos + n - 1) % n } else { (pos + 1) % n }];
                return Outcome::Redraw;
            },
            Key::Named(NamedKey::Enter) => {
                return match self.focus {
                    VHit::Shortcut | VHit::AutoEnter | VHit::Cancel => self.activate(self.focus),
                    _ => self.submit(),
                };
            },
            _ => {},
        }
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            if f.key(ev, mods) {
                self.error = None;
                return Outcome::Redraw;
            }
            return Outcome::None;
        }
        if is_key(ev, NamedKey::Space) {
            return self.activate(focus);
        }
        Outcome::None
    }

    fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if !self.capturing
            && let Some(f) = self.field(focus)
        {
            f.insert(text);
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        match self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h) {
            Some(h) => self.activate(h),
            None => {
                self.capturing = false;
                Outcome::Redraw
            },
        }
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let row_h = line + ctx.s(14.0);
        let gap = ctx.s(8.0);
        let rows = 8;
        let h = (line + ctx.s(16.0)) + ctx.s(14.0) * 2 + rows * (row_h + gap) + 3 * line + ctx.s(16.0) + row_h;
        let r = centered(ctx.bounds, ctx.s(640.0), h);
        let c = draw_frame(cv, ctx, r, tr!("Settings – speech to text", "Inställningar – tal till text"));
        self.rects.clear();
        let focus = self.focus;
        let label_w = ctx.s(170.0).min(c.w / 2);
        let ctrl_x = c.x + label_w;
        let ctrl_w = c.w - label_w;
        let mut y = c.y;
        let label = |cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, y: i32, s: &str| {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y, label_w - gap, row_h), s, ctx.theme.text_dim, false);
        };

        let fields = [
            (VHit::Whisper, tr!("Whisper URL", "Whisper-URL"), "http://server:4488/transcribe"),
            (
                VHit::Llm,
                tr!("LLM URL", "LLM-URL"),
                tr!("empty = Whisper's text is pasted as it is", "tomt = Whispers text klistras in som den är"),
            ),
            (
                VHit::Model,
                tr!("LLM model", "LLM-modell"),
                tr!("empty = the server's default model", "tomt = serverns standardmodell"),
            ),
            (
                VHit::Ssh,
                tr!("Record over SSH", "Spela in via SSH"),
                tr!("empty = this computer, otherwise e.g. me@desktop", "tomt = den här datorn, annars t.ex. jag@skrivbordet"),
            ),
            (VHit::Device, tr!("Audio device (ALSA)", "Ljudenhet (ALSA)"), "default"),
        ];
        for (hit, text, hint) in fields {
            label(cv, ctx, y, text);
            let fr = Rect::new(ctrl_x, y, ctrl_w, row_h);
            let field = self.field(hit).expect("text field");
            let empty = field.text.is_empty();
            field.draw(cv, ctx, fr, focus == hit);
            if empty && focus != hit {
                let hr = Rect::new(fr.x + ctx.s(6.0), fr.y, fr.w - ctx.s(12.0), fr.h);
                draw_text_in(cv, ctx.fonts, ctx.ui, hr, hint, t.text_disabled, false);
            }
            self.rects.push((hit, fr));
            y += row_h + gap;
        }

        label(cv, ctx, y, tr!("Speech threshold", "Taltröskel"));
        let tr = Rect::new(ctrl_x, y, ctx.s(90.0), row_h);
        self.threshold.draw(cv, ctx, tr, focus == VHit::Threshold);
        self.rects.push((VHit::Threshold, tr));
        let hint = Rect::new(tr.right() + gap * 2, y, ctrl_x + ctrl_w - tr.right() - gap * 2, row_h);
        let less = tr!("higher = less sensitive to background noise", "högre värde = mindre känslig för bakgrundsljud");
        draw_text_in(cv, ctx.fonts, ctx.ui, hint, less, t.text_disabled, false);
        y += row_h + gap;

        label(cv, ctx, y, tr!("Shortcut", "Kortkommando"));
        let sr = Rect::new(ctrl_x, y, ctx.s(200.0).min(ctrl_w), row_h);
        let text = if self.capturing {
            tr!("Press the keys…", "Tryck tangenterna…").to_string()
        } else if self.shortcut.is_empty() {
            tr!("None", "Inget").to_string()
        } else {
            self.shortcut.clone()
        };
        draw_button(cv, ctx, sr, &text, false, focus == VHit::Shortcut || self.capturing);
        self.rects.push((VHit::Shortcut, sr));
        let hint = if self.capturing {
            tr!("Esc cancels, Backspace removes it", "Esc avbryter, Backsteg tar bort")
        } else {
            tr!("click and press a new combination", "klicka och tryck en ny kombination")
        };
        let hr = Rect::new(sr.right() + gap * 2, y, ctrl_x + ctrl_w - sr.right() - gap * 2, row_h);
        draw_text_in(cv, ctx.fonts, ctx.ui, hr, hint, t.text_disabled, false);
        y += row_h + gap;

        let cr = Rect::new(ctrl_x, y, ctrl_w, row_h);
        let enter = tr!("Press Enter automatically after pasting", "Tryck Enter automatiskt efter inklistring");
        draw_checkbox(cv, ctx, cr, enter, self.auto_enter, focus == VHit::AutoEnter);
        self.rects.push((VHit::AutoEnter, cr));
        y += row_h + gap;

        let info = [
            tr!(
                "Voice mode is turned on and off with the microphone at the right end of the tab bar.",
                "Talläget slås på och av med mikrofonen längst till höger i flikraden. Det du säger"
            ),
            tr!(
                "What you say is typed into the active tab when you pause for about a second.",
                "skrivs i den aktiva fliken när du gör en paus på ungefär en sekund."
            ),
        ];
        for (i, text) in info.iter().enumerate() {
            let ir = Rect::new(c.x, y + i as i32 * line, c.w, line);
            draw_text_in(cv, ctx.fonts, ctx.ui, ir, text, t.text_disabled, false);
        }
        if let Some(err) = self.error.clone() {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y + 2 * line + ctx.s(4.0), c.w, line), &err, 0xed1515, false);
        }

        let bw = ctx.s(110.0);
        let save = Rect::new(c.right() - bw, c.bottom() - row_h, bw, row_h);
        let cancel = Rect::new(save.x - bw - gap, save.y, bw, row_h);
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == VHit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == VHit::Save);
        self.rects.push((VHit::Cancel, cancel));
        self.rects.push((VHit::Save, save));
    }
}

// ---------------------------------------------------------------------------------------------
// Tab groups

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GHit {
    Groups,
    AddGroup,
    RemoveGroup,
    GroupName,
    Tabs,
    AddTab,
    RemoveTab,
    TabUp,
    TabDown,
    TabName,
    Command,
    Dir,
    Cancel,
    Save,
}

const GROUP_FOCUS: [GHit; 14] = [
    GHit::Groups,
    GHit::AddGroup,
    GHit::RemoveGroup,
    GHit::GroupName,
    GHit::Tabs,
    GHit::AddTab,
    GHit::RemoveTab,
    GHit::TabUp,
    GHit::TabDown,
    GHit::TabName,
    GHit::Command,
    GHit::Dir,
    GHit::Cancel,
    GHit::Save,
];
const TAB_ROWS: usize = 6;

/// Tab groups: the groups on the left, the tabs of the selected group on the right.
pub struct GroupDialog {
    groups: Vec<TabGroup>,
    group: usize,
    tab: usize,
    group_scroll: usize,
    tab_scroll: usize,
    group_rows: usize,
    group_name: TextField,
    tab_name: TextField,
    command: TextField,
    dir: TextField,
    focus: GHit,
    groups_rect: Rect,
    tabs_rect: Rect,
    row_h: i32,
    rects: Vec<(GHit, Rect)>,
    error: Option<String>,
    title: String,
    usage: String,
}

impl GroupDialog {
    /// `profile` names the host of a `--connect` window, which has groups of its own.
    pub fn new(groups: &[TabGroup], profile: Option<&str>) -> GroupDialog {
        let (title, usage) = match profile {
            Some(p) => (
                trf!("Tab Groups – {p}", "Flikgrupper – {p}"),
                trf!(
                    "Only for {p}: right-click → Open Tab Group, or zemterm --connect={p} --group=NAME.",
                    "Bara för {p}: högerklick → Öppna flikgrupp, eller zemterm --connect={p} --group=NAMN."
                ),
            ),
            None => (
                tr!("Tab Groups", "Flikgrupper").to_string(),
                tr!(
                    "Opened with right-click → Open Tab Group, or with zemterm --group=NAME.",
                    "Öppnas med högerklick → Öppna flikgrupp, eller med zemterm --group=NAMN."
                )
                .to_string(),
            ),
        };
        let mut d = GroupDialog {
            title,
            usage,
            groups: groups.to_vec(),
            group: 0,
            tab: 0,
            group_scroll: 0,
            tab_scroll: 0,
            group_rows: 8,
            group_name: TextField::new(""),
            tab_name: TextField::new(""),
            command: TextField::new(""),
            dir: TextField::new(""),
            focus: GHit::Groups,
            groups_rect: Rect::default(),
            tabs_rect: Rect::default(),
            row_h: 1,
            rects: Vec::new(),
            error: None,
        };
        if d.groups.is_empty() {
            d.add_group();
        } else {
            d.load_group();
        }
        d
    }

    /// The dialog with `group` added and selected, to be named (Save Tabs as Group).
    pub fn with_new(groups: &[TabGroup], profile: Option<&str>, group: TabGroup) -> GroupDialog {
        let mut d = GroupDialog::new(groups, profile);
        d.store();
        if groups.is_empty() {
            d.groups.clear();
        }
        d.groups.push(group);
        d.group = d.groups.len() - 1;
        d.load_group();
        d.scroll_to_group();
        d.focus = GHit::GroupName;
        d
    }

    fn tabs(&self) -> &[GroupTab] {
        self.groups.get(self.group).map_or(&[], |g| &g.tabs)
    }

    /// Show the selected group in the fields.
    fn load_group(&mut self) {
        let name = self.groups.get(self.group).map(|g| g.name.clone()).unwrap_or_default();
        self.group_name = TextField::new(name);
        self.tab = 0;
        self.tab_scroll = 0;
        self.load_tab();
    }

    fn load_tab(&mut self) {
        let t = self.tabs().get(self.tab).cloned().unwrap_or_default();
        self.tab_name = TextField::new(t.name);
        self.command = TextField::new(t.command);
        self.dir = TextField::new(t.dir);
    }

    /// Copy the fields back to the selected group and tab.
    fn store(&mut self) {
        let Some(g) = self.groups.get_mut(self.group) else { return };
        g.name = self.group_name.text.clone();
        if let Some(t) = g.tabs.get_mut(self.tab) {
            t.name = self.tab_name.text.clone();
            t.command = self.command.text.clone();
            t.dir = self.dir.text.clone();
        }
    }

    fn scroll_to_group(&mut self) {
        let rows = self.group_rows.max(1);
        self.group_scroll = self.group_scroll.min(self.group).max((self.group + 1).saturating_sub(rows));
    }

    fn scroll_to_tab(&mut self) {
        self.tab_scroll = self.tab_scroll.min(self.tab).max((self.tab + 1).saturating_sub(TAB_ROWS));
    }

    fn select_group(&mut self, i: usize) {
        if i < self.groups.len() && i != self.group {
            self.store();
            self.group = i;
            self.load_group();
        }
        self.scroll_to_group();
    }

    fn select_tab(&mut self, i: usize) {
        if i < self.tabs().len() && i != self.tab {
            self.store();
            self.tab = i;
            self.load_tab();
        }
        self.scroll_to_tab();
    }

    fn add_group(&mut self) {
        self.store();
        self.groups.push(TabGroup { name: String::new(), tabs: vec![GroupTab::default()] });
        self.group = self.groups.len() - 1;
        self.load_group();
        self.scroll_to_group();
        self.focus = GHit::GroupName;
        self.group_name.click_end();
    }

    fn remove_group(&mut self) {
        if self.group < self.groups.len() {
            self.groups.remove(self.group);
            self.group = self.group.min(self.groups.len().saturating_sub(1));
            self.load_group();
            self.group_scroll = self.group_scroll.min(self.groups.len().saturating_sub(self.group_rows));
        }
        self.error = None;
    }

    fn add_tab(&mut self) {
        self.store();
        let Some(g) = self.groups.get_mut(self.group) else { return };
        let at = if g.tabs.is_empty() { 0 } else { self.tab + 1 };
        g.tabs.insert(at, GroupTab::default());
        self.tab = at;
        self.load_tab();
        self.scroll_to_tab();
        self.focus = GHit::Command;
        self.command.click_end();
    }

    fn remove_tab(&mut self) {
        let Some(g) = self.groups.get_mut(self.group) else { return };
        if self.tab < g.tabs.len() {
            g.tabs.remove(self.tab);
            self.tab = self.tab.min(g.tabs.len().saturating_sub(1));
            self.load_tab();
            self.scroll_to_tab();
        }
        self.error = None;
    }

    fn move_tab(&mut self, down: bool) {
        self.store();
        let Some(g) = self.groups.get_mut(self.group) else { return };
        let to = if down { self.tab + 1 } else { self.tab.wrapping_sub(1) };
        if self.tab < g.tabs.len() && to < g.tabs.len() {
            g.tabs.swap(self.tab, to);
            self.tab = to;
            self.scroll_to_tab();
        }
    }

    fn field(&mut self, hit: GHit) -> Option<&mut TextField> {
        let (has_group, has_tab) = (self.group < self.groups.len(), self.tab < self.tabs().len());
        match hit {
            GHit::GroupName if has_group => Some(&mut self.group_name),
            GHit::TabName if has_tab => Some(&mut self.tab_name),
            GHit::Command if has_tab => Some(&mut self.command),
            GHit::Dir if has_tab => Some(&mut self.dir),
            _ => None,
        }
    }

    fn fail(&mut self, group: usize, hit: GHit, message: String) -> Outcome {
        self.error = Some(message);
        self.select_group(group);
        self.focus = hit;
        Outcome::Redraw
    }

    fn submit(&mut self) -> Outcome {
        self.store();
        for i in 0..self.groups.len() {
            let name = self.groups[i].name.trim().to_string();
            if name.is_empty() {
                return self.fail(i, GHit::GroupName, tr!("Give the tab group a name", "Ge flikgruppen ett namn").into());
            }
            if self.groups[..i].iter().any(|g| g.name.trim().eq_ignore_ascii_case(&name)) {
                return self.fail(i, GHit::GroupName, trf!(
                    "There is already a tab group called {name}",
                    "Det finns redan en flikgrupp som heter {name}",
                ));
            }
            if self.groups[i].tabs.is_empty() {
                return self.fail(i, GHit::AddTab, trf!(
                    "The tab group {name} has no tabs",
                    "Flikgruppen {name} har inga flikar",
                ));
            }
        }
        let groups = self
            .groups
            .iter()
            .map(|g| TabGroup {
                name: g.name.trim().into(),
                tabs: g
                    .tabs
                    .iter()
                    .map(|t| GroupTab { name: t.name.trim().into(), command: t.command.trim().into(), dir: t.dir.trim().into() })
                    .collect(),
            })
            .collect();
        Outcome::Done(DialogResult::Groups(groups))
    }

    fn activate(&mut self, hit: GHit) -> Outcome {
        self.focus = hit;
        self.error = None;
        match hit {
            GHit::AddGroup => self.add_group(),
            GHit::RemoveGroup => self.remove_group(),
            GHit::AddTab => self.add_tab(),
            GHit::RemoveTab => self.remove_tab(),
            GHit::TabUp => self.move_tab(false),
            GHit::TabDown => self.move_tab(true),
            GHit::Cancel => return Outcome::Close,
            GHit::Save => return self.submit(),
            GHit::Groups | GHit::Tabs => {},
            GHit::GroupName | GHit::TabName | GHit::Command | GHit::Dir => {
                if let Some(f) = self.field(hit) {
                    f.click_end();
                }
            },
        }
        Outcome::Redraw
    }

    fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        let pos = GROUP_FOCUS.iter().position(|h| *h == self.focus).unwrap_or(0);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Outcome::Close,
            Key::Named(NamedKey::Tab) => {
                let n = GROUP_FOCUS.len();
                self.focus = GROUP_FOCUS[if mods.shift_key() { (pos + n - 1) % n } else { (pos + 1) % n }];
                return Outcome::Redraw;
            },
            Key::Named(NamedKey::Enter) => {
                return match self.focus {
                    GHit::AddGroup
                    | GHit::RemoveGroup
                    | GHit::AddTab
                    | GHit::RemoveTab
                    | GHit::TabUp
                    | GHit::TabDown
                    | GHit::Cancel => self.activate(self.focus),
                    _ => self.submit(),
                };
            },
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if matches!(self.focus, GHit::Groups | GHit::Tabs) => {
                let up = is_key(ev, NamedKey::ArrowUp);
                if self.focus == GHit::Groups {
                    let i = if up { self.group.saturating_sub(1) } else { self.group + 1 };
                    self.select_group(i);
                } else {
                    let i = if up { self.tab.saturating_sub(1) } else { self.tab + 1 };
                    self.select_tab(i);
                }
                return Outcome::Redraw;
            },
            _ => {},
        }
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            if f.key(ev, mods) {
                self.store();
                self.error = None;
                return Outcome::Redraw;
            }
            return Outcome::None;
        }
        if is_key(ev, NamedKey::Space) {
            return self.activate(focus);
        }
        Outcome::None
    }

    fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
            self.store();
        }
    }

    fn press(&mut self, x: f64, y: f64) -> Outcome {
        let row = |r: Rect, h: i32| ((y as i32 - r.y - 1) / h.max(1)) as usize;
        if self.groups_rect.contains(x, y) {
            self.focus = GHit::Groups;
            let i = row(self.groups_rect, self.row_h) + self.group_scroll;
            self.select_group(i);
            return Outcome::Redraw;
        }
        if self.tabs_rect.contains(x, y) {
            self.focus = GHit::Tabs;
            let i = row(self.tabs_rect, self.row_h) + self.tab_scroll;
            self.select_tab(i);
            return Outcome::Redraw;
        }
        match self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h) {
            Some(h) => self.activate(h),
            None => Outcome::None,
        }
    }

    fn wheel(&mut self, lines: i32) -> Outcome {
        let (scroll, len, rows) = if self.focus == GHit::Tabs {
            (&mut self.tab_scroll, self.groups.get(self.group).map_or(0, |g| g.tabs.len()), TAB_ROWS)
        } else {
            (&mut self.group_scroll, self.groups.len(), self.group_rows)
        };
        let max = len.saturating_sub(rows) as i32;
        let new = (*scroll as i32 - lines).clamp(0, max) as usize;
        if new == *scroll {
            return Outcome::None;
        }
        *scroll = new;
        Outcome::Redraw
    }

    /// A list box with the selected row highlighted.
    #[allow(clippy::too_many_arguments)]
    fn draw_list(
        cv: &mut Canvas<'_>,
        ctx: &mut Ctx<'_>,
        r: Rect,
        row_h: i32,
        rows: &[(String, String)],
        selected: usize,
        scroll: usize,
        focused: bool,
        empty: &str,
    ) {
        let t = ctx.theme;
        cv.fill(r, t.field_bg);
        cv.outline(r, if focused { t.accent } else { t.field_border }, 1);
        cv.set_clip(r.inset(1));
        if rows.is_empty() {
            let er = Rect::new(r.x + ctx.s(8.0), r.y + 1, r.w - ctx.s(16.0), row_h);
            draw_text_in(cv, ctx.fonts, ctx.ui, er, empty, t.text_dim, false);
        }
        let visible = ((r.h - 2) / row_h.max(1)) as usize;
        for (n, i) in (scroll..rows.len().min(scroll + visible)).enumerate() {
            let rr = Rect::new(r.x + 1, r.y + 1 + n as i32 * row_h, r.w - 2, row_h);
            if i == selected {
                cv.fill(rr, t.hover_bg);
            }
            let tr = Rect::new(rr.x + ctx.s(8.0), rr.y, rr.w - ctx.s(16.0), rr.h);
            let w = draw_text_in(cv, ctx.fonts, ctx.ui, tr, &rows[i].0, t.text, false);
            if !rows[i].1.is_empty() {
                let gap = ctx.s(12.0);
                let dr = Rect::new(tr.x + w + gap, rr.y, tr.right() - tr.x - w - gap, rr.h);
                if dr.w > 0 {
                    draw_text_in(cv, ctx.fonts, ctx.ui, dr, &rows[i].1, t.text_dim, false);
                }
            }
        }
        cv.reset_clip();
    }

    fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let row_h = line + ctx.s(14.0);
        let gap = ctx.s(8.0);
        self.row_h = line + ctx.s(8.0);
        let tabs_h = TAB_ROWS as i32 * self.row_h + 2;
        // Name, "Tabs", the tab list, three fields, two lines of help, an error and buttons.
        let body = (row_h + gap) + (line + gap) + tabs_h + gap * 2 + 3 * (row_h + gap) + 3 * line + ctx.s(16.0) + row_h;
        let h = (line + ctx.s(16.0)) + ctx.s(14.0) * 2 + body;
        let r = centered(ctx.bounds, ctx.s(780.0), h);
        let c = draw_frame(cv, ctx, r, &self.title);
        self.rects.clear();
        let focus = self.focus;
        let has_group = self.group < self.groups.len();
        let has_tab = self.tab < self.tabs().len();

        // Right column: the selected group.
        let left_w = ctx.s(210.0).min(c.w / 3);
        let rx = c.x + left_w + gap * 2;
        let rw = c.right() - rx;
        let label_w = ctx.s(110.0).min(rw / 3);
        let mut y = c.y;
        let label = |cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, y: i32, s: &str| {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(rx, y, label_w - gap, row_h), s, ctx.theme.text_dim, false);
        };
        let hint = |cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>, fr: Rect, s: &str| {
            let hr = Rect::new(fr.x + ctx.s(6.0), fr.y, fr.w - ctx.s(12.0), fr.h);
            draw_text_in(cv, ctx.fonts, ctx.ui, hr, s, ctx.theme.text_disabled, false);
        };

        label(cv, ctx, y, tr!("Name", "Namn"));
        let nr = Rect::new(rx + label_w, y, rw - label_w, row_h);
        self.group_name.draw(cv, ctx, nr, focus == GHit::GroupName && has_group);
        if self.group_name.text.is_empty() && focus != GHit::GroupName {
            hint(cv, ctx, nr, tr!("e.g. Devices", "t.ex. Enheter"));
        }
        if has_group {
            self.rects.push((GHit::GroupName, nr));
        }
        y += row_h + gap;

        draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(rx, y, rw, line), tr!("Tabs", "Flikar"), t.text_dim, false);
        y += line + gap;
        let bw = ctx.s(110.0);
        self.tabs_rect = Rect::new(rx, y, rw - bw - gap, tabs_h);
        let rows: Vec<(String, String)> = self
            .tabs()
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let name = if tab.name.trim().is_empty() { format!("{}.", i + 1) } else { format!("{}. {}", i + 1, tab.name.trim()) };
                let cmd = if tab.command.trim().is_empty() { tr!("shell", "skal") } else { tab.command.trim() }.to_string();
                (name, cmd)
            })
            .collect();
        let empty = if has_group { tr!("No tabs, press Add", "Inga flikar, tryck Lägg till") } else { "" };
        Self::draw_list(cv, ctx, self.tabs_rect, self.row_h, &rows, self.tab, self.tab_scroll, focus == GHit::Tabs, empty);
        let buttons = [(GHit::AddTab, tr!("Add", "Lägg till")),
            (GHit::RemoveTab, tr!("Remove", "Ta bort")),
            (GHit::TabUp, tr!("Up", "Upp")),
            (GHit::TabDown, tr!("Down", "Ned")),
        ];
        let bh = (tabs_h - 3 * ctx.s(4.0)) / 4;
        for (i, (hit, text)) in buttons.into_iter().enumerate() {
            let br = Rect::new(self.tabs_rect.right() + gap, y + i as i32 * (bh + ctx.s(4.0)), bw, bh);
            draw_button(cv, ctx, br, text, false, focus == hit);
            let usable = match hit {
                GHit::AddTab => has_group,
                GHit::TabUp => has_tab && self.tab > 0,
                GHit::TabDown => has_tab && self.tab + 1 < self.tabs().len(),
                _ => has_tab,
            };
            if usable {
                self.rects.push((hit, br));
            }
        }
        y += tabs_h + gap * 2;

        let fields = [
            (GHit::TabName, tr!("Tab name", "Fliknamn"), tr!("empty = automatic title", "tomt = automatisk titel")),
            (
                GHit::Command,
                tr!("Command", "Kommando"),
                tr!("empty = just the shell, e.g. ssh admin@10.0.0.1", "tomt = bara skalet, t.ex. ssh admin@10.0.0.1"),
            ),
            (
                GHit::Dir,
                tr!("Directory", "Katalog"),
                tr!("empty = the home directory, ~ works", "tomt = hemkatalogen, ~ fungerar"),
            ),
        ];
        for (hit, text, hint_text) in fields {
            label(cv, ctx, y, text);
            let fr = Rect::new(rx + label_w, y, rw - label_w, row_h);
            let field = match hit {
                GHit::TabName => &self.tab_name,
                GHit::Command => &self.command,
                _ => &self.dir,
            };
            field.draw(cv, ctx, fr, focus == hit && has_tab);
            if field.text.is_empty() && !(focus == hit && has_tab) {
                hint(cv, ctx, fr, hint_text);
            }
            if has_tab {
                self.rects.push((hit, fr));
            }
            y += row_h + gap;
        }
        let fields_bottom = y - gap;

        // Left column: the groups, with their buttons below.
        let lb_y = fields_bottom - row_h;
        self.groups_rect = Rect::new(c.x, c.y, left_w, lb_y - gap - c.y);
        self.group_rows = (((self.groups_rect.h - 2) / self.row_h.max(1)) as usize).max(1);
        let names: Vec<(String, String)> = self
            .groups
            .iter()
            .map(|g| {
                let name = if g.name.trim().is_empty() { tr!("(new group)", "(ny grupp)") } else { g.name.trim() }.to_string();
                (name, lang::tabs(g.tabs.len()))
            })
            .collect();
        Self::draw_list(
            cv,
            ctx,
            self.groups_rect,
            self.row_h,
            &names,
            self.group,
            self.group_scroll,
            focus == GHit::Groups,
            tr!("No tab groups", "Inga flikgrupper"),
        );
        let half = (left_w - gap) / 2;
        let add = Rect::new(c.x, lb_y, half, row_h);
        let remove = Rect::new(c.x + half + gap, lb_y, left_w - half - gap, row_h);
        draw_button(cv, ctx, add, tr!("New Group", "Ny grupp"), false, focus == GHit::AddGroup);
        draw_button(cv, ctx, remove, tr!("Remove", "Ta bort"), false, focus == GHit::RemoveGroup);
        self.rects.push((GHit::AddGroup, add));
        if has_group {
            self.rects.push((GHit::RemoveGroup, remove));
        }

        let y = fields_bottom + gap * 2;
        let info = [
            tr!(
                "The command is typed into the tab's shell once it has started, so the shell remains when it ends.",
                "Kommandot skrivs in i flikens skal när det har startat, så du är kvar i skalet när det avslutas."
            ),
            self.usage.as_str(),
        ];
        for (i, text) in info.iter().enumerate() {
            let ir = Rect::new(c.x, y + i as i32 * line, c.w, line);
            draw_text_in(cv, ctx.fonts, ctx.ui, ir, text, t.text_disabled, false);
        }
        if let Some(err) = self.error.clone() {
            draw_text_in(cv, ctx.fonts, ctx.ui, Rect::new(c.x, y + 2 * line + ctx.s(4.0), c.w, line), &err, 0xed1515, false);
        }

        let bw = ctx.s(110.0);
        let save = Rect::new(c.right() - bw, c.bottom() - row_h, bw, row_h);
        let cancel = Rect::new(save.x - bw - gap, save.y, bw, row_h);
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == GHit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == GHit::Save);
        self.rects.push((GHit::Cancel, cancel));
        self.rects.push((GHit::Save, save));
    }
}

/// Encoding menu entries grouped by region.
pub fn encoding_items(current: &str, make: fn(String) -> Action) -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action("UTF-8", make("UTF-8".into())).checked(current == "UTF-8"),
        MenuItem::separator(),
    ];
    for (en, sv, names) in encoding::GROUPS.iter().skip(1) {
        let group = if lang::swedish() { sv } else { en };
        let contains = names.contains(&current);
        let children = names
            .iter()
            .map(|n| MenuItem::action(*n, make(n.to_string())).checked(*n == current))
            .collect();
        let label = if contains { format!("{group}  ({current})") } else { group.to_string() };
        items.push(MenuItem::submenu(label, children).checked(contains));
    }
    items
}

// ---------------------------------------------------------------------------------------------

pub enum Dialog {
    Input(InputDialog),
    FontPicker(FontPicker),
    Settings(SettingsDialog),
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
