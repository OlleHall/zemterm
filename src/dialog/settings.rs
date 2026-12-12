use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{
    Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_checkbox, draw_color_preview, draw_dropdown,
    draw_frame, encoding_items, is_key,
};
use crate::actions::Action;
use crate::canvas::{Canvas, Rect, draw_text_in, elide};
use crate::config::{self, Config, Language, TabBarMode, TabBarPosition, UiTheme};
use crate::font::FontLibrary;
use crate::lang::{tr, trf};
use crate::menu::MenuItem;
use crate::schemes::{self, ColorScheme};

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
    pub(crate) original: Config,
    family: String,
    initial_family: String,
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
            initial_family: fonts.resolve_family(&cfg.font_family),
            size: TextField::new(config::fmt_size(cfg.font_size)),
            shell: TextField::new(cfg.shell.clone()),
            scrollback: TextField::new(cfg.scrollback_lines.to_string()),
            schemes: schemes::all(),
            cfg: cfg.clone(),
            original: cfg.clone(),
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
        let Some(scrollback) = self.scrollback.text.trim().parse::<usize>().ok().filter(|v| *v <= 1_000_000) else {
            self.error =
                Some(tr!("The scrollback must be 0–1000000 lines", "Historiken måste vara 0–1000000 rader").into());
            self.focus = Hit::Scrollback;
            return Outcome::Redraw;
        };
        let mut cfg = self.cfg.clone();
        if self.family != self.initial_family {
            cfg.font_family = self.family.clone();
        }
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
            items
                .push(MenuItem::action(tr!("Custom colors", "Egna färger"), Action::None).checked(true).enabled(false));
            items.push(MenuItem::separator());
        }
        items.extend(
            self.schemes
                .iter()
                .enumerate()
                .map(|(i, s)| MenuItem::action(s.name.as_ref(), Action::SettingsScheme(i)).checked(current == Some(s))),
        );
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

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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
                    | Hit::Cancel => self.activate(self.focus),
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

    pub(super) fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
        let hit = self.rects.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h);
        match hit {
            Some(h) => self.activate(h),
            None => Outcome::None,
        }
    }

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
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
        draw_checkbox(
            cv,
            ctx,
            cr,
            tr!("Show scrollbar", "Visa rullningslist"),
            self.cfg.show_scrollbar,
            focus == Hit::Scrollbar,
        );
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
            draw_text_in(
                cv,
                ctx.fonts,
                ctx.ui,
                Rect::new(c.x, y + line + ctx.s(4.0), c.w, line),
                &err,
                0xed1515,
                false,
            );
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
