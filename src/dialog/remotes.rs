use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_frame, is_key};
use crate::canvas::{Canvas, Rect, draw_text_in};
use crate::config::RemoteHost;
use crate::lang::tr;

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
    original: Vec<RemoteHost>,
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
            original: hosts.to_vec(),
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
            .map(|h| RemoteHost {
                name: h.name.trim().into(),
                host: h.host.trim().into(),
                ssh_args: h.ssh_args.trim().into(),
            })
            .collect();
        if hosts == self.original {
            return Outcome::Close;
        }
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

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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

    pub(super) fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
            self.store();
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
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

    pub(super) fn wheel(&mut self, lines: i32) -> Outcome {
        let max = self.hosts.len().saturating_sub(REMOTE_ROWS) as i32;
        let new = (self.scroll as i32 - lines).clamp(0, max) as usize;
        if new == self.scroll {
            return Outcome::None;
        }
        self.scroll = new;
        Outcome::Redraw
    }

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
        let t = ctx.theme;
        let line = ctx.line_h();
        let row_h = line + ctx.s(14.0);
        let gap = ctx.s(8.0);
        self.row_h = line + ctx.s(8.0);
        let list_h = REMOTE_ROWS as i32 * self.row_h + 2;
        let h =
            (line + ctx.s(16.0)) + ctx.s(14.0) * 2 + list_h + gap + 3 * (row_h + gap) + 3 * line + ctx.s(16.0) + row_h;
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
            let rr = Rect::new(
                self.list_rect.x + 1,
                self.list_rect.y + 1 + row as i32 * self.row_h,
                self.list_rect.w - 2,
                self.row_h,
            );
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
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == RHit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == RHit::Save);
        self.rects.push((RHit::Cancel, cancel));
        self.rects.push((RHit::Save, save));
    }
}
