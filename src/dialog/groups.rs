use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use super::{Ctx, DialogResult, Outcome, TextField, centered, draw_button, draw_frame, is_key};
use crate::canvas::{Canvas, Rect, draw_text_in};
use crate::config::{GroupTab, TabGroup};
use crate::lang::{self, tr, trf};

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
    original: Vec<TabGroup>,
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
            original: groups.to_vec(),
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
                return self.fail(
                    i,
                    GHit::GroupName,
                    tr!("Give the tab group a name", "Ge flikgruppen ett namn").into(),
                );
            }
            if self.groups[..i].iter().any(|g| g.name.trim().eq_ignore_ascii_case(&name)) {
                return self.fail(i, GHit::GroupName, trf!(
                    "There is already a tab group called {name}",
                    "Det finns redan en flikgrupp som heter {name}",
                ));
            }
            if self.groups[i].tabs.is_empty() {
                return self.fail(
                    i,
                    GHit::AddTab,
                    trf!("The tab group {name} has no tabs", "Flikgruppen {name} har inga flikar",),
                );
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
                    .map(|t| GroupTab {
                        name: t.name.trim().into(),
                        command: t.command.trim().into(),
                        dir: t.dir.trim().into(),
                    })
                    .collect(),
            })
            .collect();
        if groups == self.original {
            return Outcome::Close;
        }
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

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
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

    pub(super) fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if let Some(f) = self.field(focus) {
            f.insert(text);
            self.store();
        }
    }

    pub(super) fn press(&mut self, x: f64, y: f64) -> Outcome {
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

    pub(super) fn wheel(&mut self, lines: i32) -> Outcome {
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

    pub(super) fn draw(&mut self, cv: &mut Canvas<'_>, ctx: &mut Ctx<'_>) {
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
                let name = if tab.name.trim().is_empty() {
                    format!("{}.", i + 1)
                } else {
                    format!("{}. {}", i + 1, tab.name.trim())
                };
                let cmd =
                    if tab.command.trim().is_empty() { tr!("shell", "skal") } else { tab.command.trim() }.to_string();
                (name, cmd)
            })
            .collect();
        let empty = if has_group { tr!("No tabs, press Add", "Inga flikar, tryck Lägg till") } else { "" };
        Self::draw_list(
            cv,
            ctx,
            self.tabs_rect,
            self.row_h,
            &rows,
            self.tab,
            self.tab_scroll,
            focus == GHit::Tabs,
            empty,
        );
        let buttons = [
            (GHit::AddTab, tr!("Add", "Lägg till")),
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
                let name =
                    if g.name.trim().is_empty() { tr!("(new group)", "(ny grupp)") } else { g.name.trim() }.to_string();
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
        draw_button(cv, ctx, cancel, tr!("Cancel", "Avbryt"), false, focus == GHit::Cancel);
        draw_button(cv, ctx, save, tr!("Save", "Spara"), true, focus == GHit::Save);
        self.rects.push((GHit::Cancel, cancel));
        self.rects.push((GHit::Save, save));
    }
}
