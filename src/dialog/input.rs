use winit::event::KeyEvent;
use winit::keyboard::{ModifiersState, NamedKey};

use super::{Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_frame, is_key};
use crate::canvas::{Canvas, Rect, draw_text_in};
use crate::config::{self};
use crate::lang::{tr, trf};

#[derive(PartialEq, Eq)]
pub enum InputKind {
    FontSize,
    RenameTab,
    StartProfile { overwrite: Option<String> },
}

pub struct InputDialog {
    kind: InputKind,
    title: String,
    label: String,
    pub(super) field: TextField,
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

    pub fn start_profile() -> InputDialog {
        InputDialog {
            kind: InputKind::StartProfile { overwrite: None },
            title: tr!("Save Start Profile", "Spara startprofil").into(),
            label: tr!("Profile name for this window layout", "Profilnamn för den här fönsterlayouten").into(),
            field: TextField::new("standard"),
            error: None,
            ok_rect: Rect::default(),
            cancel_rect: Rect::default(),
        }
    }

    fn submit(&mut self) -> Outcome {
        match &mut self.kind {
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
            InputKind::StartProfile { overwrite } => {
                let name = self.field.text.trim();
                match crate::profile::path(name) {
                    Err(e) => self.error = Some(e),
                    Ok(path) if path.exists() && overwrite.as_deref() != Some(name) => {
                        *overwrite = Some(name.to_string());
                        self.error = Some(
                            tr!(
                                "Replace existing profile? Press OK again.",
                                "Ersätta befintlig profil? Tryck OK igen."
                            )
                            .into(),
                        );
                    },
                    Ok(_) => return Outcome::Done(DialogResult::StartProfile(name.to_owned())),
                }
                Outcome::Redraw
            },
            InputKind::RenameTab => Outcome::Done(DialogResult::RenameTab(self.field.text.trim().to_string())),
        }
    }

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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
            if let InputKind::StartProfile { overwrite } = &mut self.kind {
                *overwrite = None;
            }
            self.error = None;
            Outcome::Redraw
        } else {
            Outcome::None
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
        if self.ok_rect.contains(x, y) {
            return self.submit();
        }
        if self.cancel_rect.contains(x, y) {
            return Outcome::Close;
        }
        Outcome::None
    }

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let line = ctx.line_h();
        let field_h = line + ctx.s(12.0);
        let btn_h = line + ctx.s(12.0);
        let h = ctx.s(16.0)
            + line
            + ctx.s(14.0) * 2
            + line
            + ctx.s(8.0)
            + field_h
            + ctx.s(16.0)
            + line
            + btn_h
            + ctx.s(14.0);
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
