use std::time::Instant;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_checkbox, draw_frame};
use crate::canvas::{Canvas, Rect, draw_text_in, text_width};
use crate::config::{self};
use crate::font::FontLibrary;
use crate::lang::tr;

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

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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

    pub(super) fn insert_text(&mut self, text: &str) {
        match self.focus {
            PickerFocus::Search => {
                self.search.insert(text);
                self.refilter(None);
                self.ensure_visible();
            },
            PickerFocus::Size => self.size.insert(text),
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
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
                let double = self.last_click.is_some_and(|(t, r)| r == row && t.elapsed().as_millis() < 400);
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

    pub(super) fn wheel(&mut self, lines: i32) -> Outcome {
        let max = self.filtered.len().saturating_sub(self.visible_rows());
        let new = (self.scroll as i32 - lines).clamp(0, max as i32) as usize;
        if new != self.scroll {
            self.scroll = new;
            return Outcome::Redraw;
        }
        Outcome::None
    }

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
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
        self.check_rect =
            Rect::new(c.x, self.ok_rect.y, ctx.s(26.0) + text_width(ctx.fonts, ctx.ui, check_label), btn_h);
        draw_checkbox(cv, ctx, self.check_rect, check_label, self.show_all, false);
        if let Some(err) = self.error.clone() {
            let ew = self.cancel_rect.x - self.check_rect.right() - 2 * gap;
            draw_text_in(
                cv,
                ctx.fonts,
                ctx.ui,
                Rect::new(self.check_rect.right() + gap, self.ok_rect.y, ew, btn_h),
                &err,
                0xed1515,
                false,
            );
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
            draw_text_in(
                cv,
                ctx.fonts,
                ctx.ui,
                r,
                tr!("No fonts match", "Inga teckensnitt matchar"),
                t.text_dim,
                false,
            );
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
