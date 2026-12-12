use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_checkbox, draw_frame, is_key};
use crate::actions::KeyCombo;
use crate::canvas::{Canvas, Rect, draw_text_in};
use crate::config::{self, VoiceConfig};
use crate::lang::{tr, trf};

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
    pub original: VoiceConfig,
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
            original: v.clone(),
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

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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

    pub(super) fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if !self.capturing
            && let Some(f) = self.field(focus)
        {
            f.insert(text);
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
        match self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h) {
            Some(h) => self.activate(h),
            None => {
                self.capturing = false;
                Outcome::Redraw
            },
        }
    }

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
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
                tr!(
                    "empty = this computer, otherwise e.g. me@desktop",
                    "tomt = den här datorn, annars t.ex. jag@skrivbordet"
                ),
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
            draw_text_in(
                cv,
                ctx.fonts,
                ctx.ui,
                Rect::new(c.x, y + 2 * line + ctx.s(4.0), c.w, line),
                &err,
                0xed1515,
                false,
            );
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
