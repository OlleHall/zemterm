//! Popup menus with nested submenus, drawn inside the window.

use std::time::Instant;

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::actions::Action;
use crate::canvas::{Canvas, Rect, draw_text, text_width};
use crate::font::{FontLibrary, SetId};
use crate::theme::Theme;

#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub action: Option<Action>,
    pub children: Vec<MenuItem>,
    pub checked: bool,
    pub enabled: bool,
    pub separator: bool,
    /// Performed when this item's submenu opens (e.g. to fetch its contents).
    pub on_open: Option<Action>,
}

impl MenuItem {
    pub fn action(label: impl Into<String>, action: Action) -> MenuItem {
        MenuItem {
            label: label.into(),
            shortcut: None,
            action: Some(action),
            children: Vec::new(),
            checked: false,
            enabled: true,
            separator: false,
            on_open: None,
        }
    }

    pub fn submenu(label: impl Into<String>, children: Vec<MenuItem>) -> MenuItem {
        MenuItem {
            label: label.into(),
            shortcut: None,
            action: None,
            enabled: !children.is_empty(),
            children,
            checked: false,
            separator: false,
            on_open: None,
        }
    }

    pub fn separator() -> MenuItem {
        MenuItem {
            label: String::new(),
            shortcut: None,
            action: None,
            children: Vec::new(),
            checked: false,
            enabled: false,
            separator: true,
            on_open: None,
        }
    }

    /// Non-interactive informational line.
    pub fn header(label: impl Into<String>) -> MenuItem {
        MenuItem {
            label: label.into(),
            shortcut: None,
            action: None,
            children: Vec::new(),
            checked: false,
            enabled: false,
            separator: false,
            on_open: None,
        }
    }

    pub fn shortcut(mut self, s: Option<String>) -> MenuItem {
        self.shortcut = s;
        self
    }

    pub fn checked(mut self, c: bool) -> MenuItem {
        self.checked = c;
        self
    }

    pub fn enabled(mut self, e: bool) -> MenuItem {
        self.enabled = e;
        self
    }

    pub fn on_open(mut self, a: Action) -> MenuItem {
        self.on_open = Some(a);
        self
    }

    fn selectable(&self) -> bool {
        !self.separator && self.enabled
    }
}

#[derive(Clone, Copy)]
pub struct MenuMetrics {
    item_h: i32,
    sep_h: i32,
    pad_x: i32,
    check_w: i32,
    arrow_w: i32,
    gap: i32,
    vpad: i32,
    scale: f32,
}

impl MenuMetrics {
    pub fn new(scale: f64, line_h: i32) -> MenuMetrics {
        let s = |v: f64| (v * scale).round() as i32;
        MenuMetrics {
            item_h: line_h + s(9.0),
            sep_h: s(9.0).max(3),
            pad_x: s(12.0),
            check_w: s(26.0),
            arrow_w: s(20.0),
            gap: s(32.0),
            vpad: s(4.0),
            scale: scale as f32,
        }
    }

    fn height(&self, item: &MenuItem) -> i32 {
        if item.separator { self.sep_h } else { self.item_h }
    }
}

struct Level {
    items: Vec<MenuItem>,
    rect: Rect,
    hover: Option<usize>,
    scroll: usize,
    open_child: Option<usize>,
    scrollable: bool,
}

impl Level {
    /// Visible rows as (item index, rect).
    fn rows(&self, m: &MenuMetrics) -> Vec<(usize, Rect)> {
        let mut out = Vec::new();
        let mut y = self.rect.y + m.vpad;
        let bottom = self.rect.bottom() - m.vpad;
        for (i, item) in self.items.iter().enumerate().skip(self.scroll) {
            let h = m.height(item);
            if y + h > bottom {
                break;
            }
            out.push((i, Rect::new(self.rect.x + 1, y, self.rect.w - 2, h)));
            y += h;
        }
        out
    }

    fn max_scroll(&self, m: &MenuMetrics) -> usize {
        let avail = self.rect.h - 2 * m.vpad;
        let mut h = 0;
        for (i, item) in self.items.iter().enumerate().rev() {
            h += m.height(item);
            if h > avail {
                return i + 1;
            }
        }
        0
    }

    fn item_at(&self, m: &MenuMetrics, x: f64, y: f64) -> Option<usize> {
        self.rows(m).into_iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| i)
    }

    fn ensure_visible(&mut self, m: &MenuMetrics, idx: usize) {
        if idx < self.scroll {
            self.scroll = idx;
        }
        while !self.rows(m).iter().any(|(i, _)| *i == idx) && self.scroll < self.items.len() {
            self.scroll += 1;
        }
    }
}

pub enum MenuEvent {
    None,
    Redraw,
    Close,
    Activate(Action),
}

/// Which menu is open, so that its contents can be rebuilt while it is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuKind {
    #[default]
    Other,
    /// Right-click menu of the terminal.
    Context,
    /// Right-click menu of the tab bar.
    TabBar,
    /// The menu next to the new tab button.
    NewTab,
}

pub struct Menu {
    levels: Vec<Level>,
    m: MenuMetrics,
    ui: SetId,
    bounds: Rect,
    origin: (f64, f64),
    opened: Instant,
    pub kind: MenuKind,
    /// `on_open` action of a submenu that just opened, for the caller to perform.
    open_hook: Option<Action>,
}

impl Menu {
    pub fn new(
        items: Vec<MenuItem>,
        x: f64,
        y: f64,
        fonts: &mut FontLibrary,
        ui: SetId,
        scale: f64,
        bounds: Rect,
    ) -> Menu {
        let m = MenuMetrics::new(scale, fonts.get(ui).cell_h);
        let level = layout(fonts, ui, &m, items, x as i32, y as i32, None, bounds);
        Menu {
            levels: vec![level],
            m,
            ui,
            bounds,
            origin: (x, y),
            opened: Instant::now(),
            kind: MenuKind::Other,
            open_hook: None,
        }
    }

    pub fn with_kind(mut self, kind: MenuKind) -> Menu {
        self.kind = kind;
        self
    }

    /// A menu opened from a button: below it, or above it when there is no room below.
    pub fn at_button(
        items: Vec<MenuItem>,
        button: Rect,
        fonts: &mut FontLibrary,
        ui: SetId,
        scale: f64,
        bounds: Rect,
    ) -> Menu {
        let mut menu = Menu::new(items, button.x as f64, button.bottom() as f64, fonts, ui, scale, bounds);
        let r = &mut menu.levels[0].rect;
        if r.y < button.bottom() {
            r.y = (button.y - r.h).max(bounds.y);
        }
        menu
    }

    /// The `on_open` action of a submenu opened since the last call.
    pub fn take_open_hook(&mut self) -> Option<Action> {
        self.open_hook.take()
    }

    /// Replace the items (e.g. when a submenu's contents arrive) keeping the menu where it
    /// is, with the same submenus open and the same items highlighted.
    pub fn update_items(&mut self, fonts: &mut FontLibrary, items: Vec<MenuItem>) {
        let old: Vec<(Option<usize>, Option<usize>, usize)> =
            self.levels.iter().map(|l| (l.open_child, l.hover, l.scroll)).collect();
        let first = self.levels[0].rect;
        let mut level = layout(fonts, self.ui, &self.m, items, first.x, first.y, None, self.bounds);
        level.rect.w = level.rect.w.max(first.w);
        level.rect.x = level.rect.x.min((self.bounds.right() - level.rect.w).max(self.bounds.x));
        self.levels = vec![level];
        for (li, &(open, hover, scroll)) in old.iter().enumerate() {
            let m = self.m;
            let Some(level) = self.levels.get_mut(li) else { break };
            level.hover = hover.filter(|&h| level.items.get(h).is_some_and(MenuItem::selectable));
            level.scroll = scroll.min(level.max_scroll(&m));
            match open {
                Some(c) if level.items.get(c).is_some_and(|i| !i.children.is_empty() && i.enabled) => {
                    self.open_submenu_quiet(fonts, li, c);
                },
                _ => break,
            }
        }
    }

    /// A menu used as a drop-down below a widget.
    pub fn dropdown(
        items: Vec<MenuItem>,
        anchor: Rect,
        fonts: &mut FontLibrary,
        ui: SetId,
        scale: f64,
        bounds: Rect,
    ) -> Menu {
        let mut menu = Menu::new(items, anchor.x as f64, anchor.bottom() as f64, fonts, ui, scale, bounds);
        let l = &mut menu.levels[0];
        l.rect.w = l.rect.w.max(anchor.w);
        if l.rect.right() > bounds.right() {
            l.rect.x = (bounds.right() - l.rect.w).max(bounds.x);
        }
        if let Some(i) = l.items.iter().position(|it| it.checked) {
            l.hover = Some(i);
            let m = menu.m;
            menu.levels[0].ensure_visible(&m, i);
        }
        menu
    }

    fn level_at(&self, x: f64, y: f64) -> Option<usize> {
        (0..self.levels.len()).rev().find(|&i| self.levels[i].rect.contains(x, y))
    }

    fn open_submenu(&mut self, fonts: &mut FontLibrary, li: usize, idx: usize) {
        self.open_submenu_quiet(fonts, li, idx);
        if self.levels[li].open_child == Some(idx) {
            self.open_hook = self.levels[li].items[idx].on_open.clone();
        }
    }

    fn open_submenu_quiet(&mut self, fonts: &mut FontLibrary, li: usize, idx: usize) {
        self.levels.truncate(li + 1);
        let level = &mut self.levels[li];
        level.open_child = None;
        let item = &level.items[idx];
        if item.children.is_empty() || !item.enabled {
            return;
        }
        let Some(row) = level.rows(&self.m).into_iter().find(|(i, _)| *i == idx).map(|(_, r)| r) else {
            return;
        };
        let children = item.children.clone();
        let parent = level.rect;
        level.open_child = Some(idx);
        let overlap = (2.0 * self.m.scale).round() as i32;
        let child = layout(
            fonts,
            self.ui,
            &self.m,
            children,
            parent.right() - overlap,
            row.y - self.m.vpad,
            Some(parent),
            self.bounds,
        );
        self.levels.push(child);
    }

    pub fn mouse_move(&mut self, fonts: &mut FontLibrary, x: f64, y: f64) -> MenuEvent {
        let Some(li) = self.level_at(x, y) else { return MenuEvent::None };
        let m = self.m;
        let idx = self.levels[li].item_at(&m, x, y).filter(|&i| self.levels[li].items[i].selectable());
        if self.levels[li].hover == idx && (idx.is_none() || self.levels[li].open_child == idx) {
            return MenuEvent::None;
        }
        self.levels[li].hover = idx;
        match idx {
            Some(i) if !self.levels[li].items[i].children.is_empty() => {
                if self.levels[li].open_child != Some(i) {
                    self.open_submenu(fonts, li, i);
                }
            },
            Some(_) => {
                self.levels.truncate(li + 1);
                self.levels[li].open_child = None;
            },
            None => {},
        }
        MenuEvent::Redraw
    }

    pub fn press(&mut self, fonts: &mut FontLibrary, x: f64, y: f64) -> MenuEvent {
        let Some(li) = self.level_at(x, y) else { return MenuEvent::Close };
        let m = self.m;
        if let Some(i) = self.levels[li].item_at(&m, x, y)
            && !self.levels[li].items[i].children.is_empty()
            && self.levels[li].open_child != Some(i)
        {
            self.open_submenu(fonts, li, i);
            return MenuEvent::Redraw;
        }
        MenuEvent::None
    }

    pub fn release(&mut self, x: f64, y: f64) -> MenuEvent {
        let moved = (x - self.origin.0).abs() + (y - self.origin.1).abs() > 6.0;
        if !moved && self.opened.elapsed().as_millis() < 350 {
            return MenuEvent::None;
        }
        let Some(li) = self.level_at(x, y) else { return MenuEvent::None };
        let m = self.m;
        match self.levels[li].item_at(&m, x, y).map(|i| &self.levels[li].items[i]) {
            Some(item) if item.selectable() && item.children.is_empty() => {
                item.action.clone().map_or(MenuEvent::None, MenuEvent::Activate)
            },
            _ => MenuEvent::None,
        }
    }

    pub fn wheel(&mut self, x: f64, y: f64, lines: i32) -> MenuEvent {
        let Some(li) = self.level_at(x, y) else { return MenuEvent::None };
        let m = self.m;
        let level = &mut self.levels[li];
        if !level.scrollable {
            return MenuEvent::None;
        }
        let max = level.max_scroll(&m) as i32;
        let new = (level.scroll as i32 - lines).clamp(0, max) as usize;
        if new != level.scroll {
            level.scroll = new;
            self.levels.truncate(li + 1);
            self.levels[li].open_child = None;
            return MenuEvent::Redraw;
        }
        MenuEvent::None
    }

    pub fn key(&mut self, fonts: &mut FontLibrary, ev: &KeyEvent) -> MenuEvent {
        let m = self.m;
        let li = self.levels.len() - 1;
        let step = |level: &Level, from: Option<usize>, dir: i32| -> Option<usize> {
            let n = level.items.len() as i32;
            let mut i = from.map_or(if dir > 0 { -1 } else { n }, |v| v as i32);
            for _ in 0..n {
                i = (i + dir).rem_euclid(n);
                if level.items[i as usize].selectable() {
                    return Some(i as usize);
                }
            }
            None
        };
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::ArrowUp) => {
                let dir = if ev.logical_key == Key::Named(NamedKey::ArrowDown) { 1 } else { -1 };
                let level = &mut self.levels[li];
                level.hover = step(level, level.hover, dir);
                if let Some(h) = level.hover {
                    level.ensure_visible(&m, h);
                }
                MenuEvent::Redraw
            },
            Key::Named(NamedKey::Home) | Key::Named(NamedKey::End) => {
                let level = &mut self.levels[li];
                level.hover = if ev.logical_key == Key::Named(NamedKey::Home) {
                    step(level, None, 1)
                } else {
                    step(level, None, -1)
                };
                if let Some(h) = level.hover {
                    level.ensure_visible(&m, h);
                }
                MenuEvent::Redraw
            },
            Key::Named(NamedKey::PageDown) | Key::Named(NamedKey::PageUp) => {
                let dir = if ev.logical_key == Key::Named(NamedKey::PageDown) { 1 } else { -1 };
                for _ in 0..10 {
                    let level = &mut self.levels[li];
                    level.hover = step(level, level.hover, dir);
                }
                if let Some(h) = self.levels[li].hover {
                    self.levels[li].ensure_visible(&m, h);
                }
                MenuEvent::Redraw
            },
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(h) = self.levels[li].hover
                    && !self.levels[li].items[h].children.is_empty()
                {
                    self.open_submenu(fonts, li, h);
                    if let Some(child) = self.levels.get_mut(li + 1) {
                        child.hover = step(child, None, 1);
                    }
                    return MenuEvent::Redraw;
                }
                MenuEvent::None
            },
            Key::Named(NamedKey::ArrowLeft) => {
                if self.levels.len() > 1 {
                    self.levels.pop();
                    if let Some(l) = self.levels.last_mut() {
                        l.open_child = None;
                    }
                    return MenuEvent::Redraw;
                }
                MenuEvent::None
            },
            Key::Named(NamedKey::Escape) => {
                if self.levels.len() > 1 {
                    self.levels.pop();
                    if let Some(l) = self.levels.last_mut() {
                        l.open_child = None;
                    }
                    MenuEvent::Redraw
                } else {
                    MenuEvent::Close
                }
            },
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
                let Some(h) = self.levels[li].hover else { return MenuEvent::None };
                let item = &self.levels[li].items[h];
                if !item.children.is_empty() {
                    self.open_submenu(fonts, li, h);
                    if let Some(child) = self.levels.get_mut(li + 1) {
                        child.hover = step(child, None, 1);
                    }
                    return MenuEvent::Redraw;
                }
                item.action.clone().map_or(MenuEvent::None, MenuEvent::Activate)
            },
            _ => MenuEvent::None,
        }
    }

    pub fn draw(&self, cv: &mut Canvas<'_>, fonts: &mut FontLibrary, theme: &Theme) {
        let m = &self.m;
        let ui = self.ui;
        let (line_h, baseline) = {
            let f = fonts.get(ui);
            (f.cell_h, f.baseline)
        };
        for level in &self.levels {
            let r = level.rect;
            cv.shadow(r, (6.0 * m.scale) as i32);
            cv.fill(r, theme.menu_bg);
            cv.outline(r, theme.menu_border, 1);
            cv.set_clip(r.inset(1));
            for (i, row) in level.rows(m) {
                let item = &level.items[i];
                if item.separator {
                    let y = row.y + row.h / 2;
                    cv.fill(Rect::new(row.x + m.pad_x / 2, y, row.w - m.pad_x, 1), theme.separator);
                    continue;
                }
                let hovered = level.hover == Some(i) || level.open_child == Some(i);
                if hovered && item.selectable() {
                    let hr = Rect::new(row.x + 3, row.y + 1, row.w - 6, row.h - 2);
                    cv.fill(hr, theme.hover_bg);
                    cv.outline(hr, theme.accent, 1);
                }
                let color = if item.enabled {
                    theme.text
                } else if item.action.is_none() && item.children.is_empty() {
                    theme.text_dim
                } else {
                    theme.text_disabled
                };
                if item.checked {
                    let cx = row.x as f32 + m.check_w as f32 / 2.0 + 1.0;
                    let cy = row.y as f32 + row.h as f32 / 2.0;
                    cv.disc(cx, cy, 3.5 * m.scale, if item.enabled { theme.accent } else { theme.text_disabled });
                }
                let ty = row.y + (row.h - line_h) / 2 + baseline;
                draw_text(cv, fonts, ui, row.x + m.check_w, ty, &item.label, color);
                if let Some(sc) = &item.shortcut {
                    let w = text_width(fonts, ui, sc);
                    let x = row.right() - m.arrow_w - w;
                    draw_text(
                        cv,
                        fonts,
                        ui,
                        x,
                        ty,
                        sc,
                        if item.enabled { theme.text_dim } else { theme.text_disabled },
                    );
                }
                if !item.children.is_empty() {
                    let ax = (row.right() - m.arrow_w / 2 - 2) as f32;
                    let ay = row.y as f32 + row.h as f32 / 2.0;
                    let s = 3.5 * m.scale;
                    let c = if item.enabled { theme.text } else { theme.text_disabled };
                    cv.line(ax - s / 2.0, ay - s, ax + s / 2.0, ay, 1.4 * m.scale, c);
                    cv.line(ax + s / 2.0, ay, ax - s / 2.0, ay + s, 1.4 * m.scale, c);
                }
            }
            if level.scrollable {
                // Scroll position indicator.
                let total = level.items.len().max(1) as f32;
                let vis = level.rows(m).len() as f32;
                let track = Rect::new(r.right() - 4, r.y + m.vpad, 3, r.h - 2 * m.vpad);
                let th = ((vis / total) * track.h as f32).max(12.0) as i32;
                let ty = track.y + ((level.scroll as f32 / total) * track.h as f32) as i32;
                cv.fill(Rect::new(track.x, ty, track.w, th.min(track.bottom() - ty)), theme.scrollbar_thumb);
            }
            cv.reset_clip();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn layout(
    fonts: &mut FontLibrary,
    ui: SetId,
    m: &MenuMetrics,
    items: Vec<MenuItem>,
    x: i32,
    y: i32,
    parent: Option<Rect>,
    bounds: Rect,
) -> Level {
    let label_w = items.iter().map(|i| text_width(fonts, ui, &i.label)).max().unwrap_or(0);
    let sc_w = items.iter().filter_map(|i| i.shortcut.as_ref()).map(|s| text_width(fonts, ui, s)).max().unwrap_or(0);
    let w = 2 + m.check_w + label_w + if sc_w > 0 { m.gap + sc_w } else { 0 } + m.arrow_w + m.pad_x / 2;
    let w = w.min(bounds.w).max((140.0 * m.scale) as i32);
    let content_h: i32 = items.iter().map(|i| m.height(i)).sum::<i32>() + 2 * m.vpad;
    let h = content_h.min(bounds.h);
    let mut x = x;
    let mut y = y;
    if x + w > bounds.right() {
        x = match parent {
            Some(p) => p.x - w + (2.0 * m.scale) as i32,
            None => bounds.right() - w,
        };
    }
    x = x.max(bounds.x);
    if y + h > bounds.bottom() {
        y = bounds.bottom() - h;
    }
    y = y.max(bounds.y);
    Level { items, rect: Rect::new(x, y, w, h), hover: None, scroll: 0, open_child: None, scrollable: content_h > h }
}
