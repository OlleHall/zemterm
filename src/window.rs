//! A top-level window: tab bar, terminal view, scrollbar and overlays.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::boxdraw;
use crate::canvas::{Canvas, Rect, draw_text, draw_text_in_styled, elide, mix, text_width, text_width_styled};
use crate::config::{ColorConfig, Config, TabBarMode, TabBarPosition, parse_color};
use crate::dialog::{Ctx, Dialog};
use crate::font::{BOLD, FontLibrary, ITALIC, SetId};
use crate::menu::Menu;
use crate::session::{GridSize, Listener, Session};
use crate::theme::Theme;
use crate::voice::Phase;

/// UI font size in points.
pub const UI_FONT_PT: f32 = 10.0;

/// The on-screen notice (e.g. the font size after zooming) stays this long, then fades.
const OSD_SHOW: Duration = Duration::from_millis(900);
const OSD_FADE: Duration = Duration::from_millis(300);
const OSD_FONT_PT: f32 = 20.0;

pub struct Palette {
    pub c: [u32; 269],
    pub sel_bg: u32,
    pub sel_fg: Option<u32>,
    pub cursor: Option<u32>,
    pub root_tab: u32,
    pub voice_bar: u32,
}

impl Palette {
    pub fn new(cfg: &ColorConfig) -> Palette {
        let def = ColorConfig::default();
        let get = |s: &str, d: &str| parse_color(s).or_else(|| parse_color(d)).unwrap_or(0);
        let mut c = [0u32; 269];
        for i in 0..8 {
            c[i] = get(&cfg.normal[i], &def.normal[i]);
            c[i + 8] = get(&cfg.bright[i], &def.bright[i]);
        }
        let level = |v: usize| if v == 0 { 0 } else { 55 + 40 * v as u32 };
        for i in 0..216 {
            let (r, g, b) = (i / 36, (i / 6) % 6, i % 6);
            c[16 + i] = level(r) << 16 | level(g) << 8 | level(b);
        }
        for i in 0..24 {
            let v = 8 + 10 * i as u32;
            c[232 + i] = v << 16 | v << 8 | v;
        }
        let fg = get(&cfg.foreground, &def.foreground);
        let bg = get(&cfg.background, &def.background);
        c[NamedColor::Foreground as usize] = fg;
        c[NamedColor::Background as usize] = bg;
        c[NamedColor::Cursor as usize] = parse_color(&cfg.cursor).unwrap_or(fg);
        let dim = |v: u32| {
            let f = |x: u32| ((x & 0xff) * 2 / 3) & 0xff;
            f(v >> 16) << 16 | f(v >> 8) << 8 | f(v)
        };
        for i in 0..8 {
            c[NamedColor::DimBlack as usize + i] = dim(c[i]);
        }
        c[NamedColor::BrightForeground as usize] = fg;
        c[NamedColor::DimForeground as usize] = dim(fg);
        Palette {
            c,
            sel_bg: parse_color(&cfg.selection_background).unwrap_or(0x2f6fa3),
            sel_fg: parse_color(&cfg.selection_foreground),
            cursor: parse_color(&cfg.cursor),
            root_tab: get(&cfg.root_tab, &def.root_tab),
            voice_bar: get(&cfg.voice_bar, &def.voice_bar),
        }
    }

    pub fn fg(&self) -> u32 {
        self.c[NamedColor::Foreground as usize]
    }

    pub fn bg(&self) -> u32 {
        self.c[NamedColor::Background as usize]
    }
}

pub fn rgb_u32(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

pub fn u32_rgb(v: u32) -> Rgb {
    Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
}

fn lookup(idx: usize, colors: &Colors, pal: &Palette) -> u32 {
    colors[idx].map(rgb_u32).unwrap_or(pal.c[idx])
}

fn resolve_bg(c: Color, colors: &Colors, pal: &Palette) -> u32 {
    match c {
        Color::Spec(rgb) => rgb_u32(rgb),
        Color::Named(n) => lookup(n as usize, colors, pal),
        Color::Indexed(i) => lookup(i as usize, colors, pal),
    }
}

fn resolve_fg(c: Color, flags: Flags, colors: &Colors, pal: &Palette, bold_bright: bool) -> u32 {
    let dim_bold = flags & Flags::DIM_BOLD;
    match c {
        Color::Spec(rgb) => {
            let v = rgb_u32(rgb);
            if flags.contains(Flags::DIM) { mix(v, 0, 85) } else { v }
        },
        Color::Named(n) => {
            let idx = if dim_bold == Flags::DIM_BOLD && n == NamedColor::Foreground {
                NamedColor::DimForeground
            } else if bold_bright && dim_bold == Flags::BOLD {
                n.to_bright()
            } else if dim_bold == Flags::DIM || (!bold_bright && dim_bold == Flags::DIM_BOLD) {
                n.to_dim()
            } else {
                n
            };
            lookup(idx as usize, colors, pal)
        },
        Color::Indexed(i) => {
            let idx = match (bold_bright, dim_bold, i) {
                (true, Flags::BOLD, 0..=7) => i as usize + 8,
                (false, Flags::DIM, 8..=15) => i as usize - 8,
                (false, Flags::DIM, 0..=7) => NamedColor::DimBlack as usize + i as usize,
                _ => i as usize,
            };
            lookup(idx, colors, pal)
        },
    }
}

#[derive(Clone)]
struct CellSnap {
    c: char,
    fg: u32,
    bg: u32,
    ul: u32,
    flags: Flags,
    zw: Option<Vec<char>>,
}

struct Snap {
    cols: usize,
    rows: usize,
    cells: Vec<CellSnap>,
    cursor: Option<(usize, usize, CursorShape)>,
    display_offset: usize,
    history: usize,
}

fn snapshot(term: &Term<Listener>, pal: &Palette, bold_bright: bool, size: GridSize) -> Snap {
    let (cols, rows) = (size.cols.min(term.columns()), size.rows.min(term.screen_lines()));
    let blank = CellSnap { c: ' ', fg: pal.fg(), bg: pal.bg(), ul: pal.fg(), flags: Flags::empty(), zw: None };
    let mut cells = vec![blank; cols * rows];
    let content = term.renderable_content();
    let colors = content.colors;
    let offset = content.display_offset;
    let cursor = content.cursor;
    let selection = content.selection;
    for ind in content.display_iter {
        let row = ind.point.line.0 + offset as i32;
        let col = ind.point.column.0;
        if row < 0 || row as usize >= rows || col >= cols {
            continue;
        }
        let cell = ind.cell;
        let flags = cell.flags;
        let mut fg = resolve_fg(cell.fg, flags, colors, pal, bold_bright);
        let mut bg = resolve_bg(cell.bg, colors, pal);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if selection.is_some_and(|s| s.contains_cell(&ind, cursor.point, cursor.shape)) {
            bg = pal.sel_bg;
            if let Some(f) = pal.sel_fg {
                fg = f;
            }
        }
        let ul = cell.underline_color().map_or(fg, |c| resolve_bg(c, colors, pal));
        cells[row as usize * cols + col] =
            CellSnap { c: cell.c, fg, bg, ul, flags, zw: cell.zerowidth().map(<[char]>::to_vec) };
    }
    let crow = cursor.point.line.0 + offset as i32;
    let cursor =
        (cursor.shape != CursorShape::Hidden && crow >= 0 && (crow as usize) < rows && cursor.point.column.0 < cols)
            .then_some((cursor.point.column.0, crow as usize, cursor.shape));
    Snap { cols, rows, cells, cursor, display_offset: offset, history: term.grid().history_size() }
}

pub struct Layout {
    pub tab_bar: Rect,
    pub term: Rect,
    pub scrollbar: Rect,
}

pub struct TabDrag {
    pub index: usize,
    pub start_x: f64,
    pub moved: bool,
}

#[derive(Default)]
pub struct MouseState {
    pub x: f64,
    pub y: f64,
    pub left_down: bool,
    pub selecting: bool,
    /// Original URL while dragging from a double click.
    pub url_anchor: Option<SelectionRange>,
    pub click_count: u32,
    pub last_click: Option<Instant>,
    pub last_click_pos: (i32, i32),
    pub tab_drag: Option<TabDrag>,
    pub sb_drag: Option<f64>,
    pub report_button: Option<u8>,
    pub last_report_cell: Option<(usize, usize)>,
    pub scroll_px: f64,
}

pub struct TermWindow {
    pub window: Rc<Window>,
    _context: softbuffer::Context<Rc<Window>>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    frame: Vec<u32>,
    pub tabs: Vec<Session>,
    pub active: usize,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub mods: ModifiersState,
    pub focused: bool,
    pub mouse: MouseState,
    pub menu: Option<Menu>,
    pub dialogs: Vec<Dialog>,
    pub ui: SetId,
    pub tab_rects: Vec<Rect>,
    pub close_rects: Vec<Rect>,
    pub plus_rect: Rect,
    /// Arrow next to the new tab button that opens the remote hosts menu.
    pub remote_rect: Rect,
    pub tab_hover: Option<usize>,
    pub close_hover: Option<usize>,
    pub plus_hover: bool,
    pub remote_hover: bool,
    /// Voice mode, shown by the tab bar's color and the microphone button at its right end.
    pub voice: Phase,
    pub voice_rect: Rect,
    pub voice_hover: bool,
    /// Host of a `--connect` process, shown in the window title.
    pub host: Option<String>,
    /// Order in which the windows were opened.
    pub seq: u64,
    pub fullscreen: bool,
    /// (history, display offset, rows) of the last rendered frame, for scrollbar hit tests.
    pub sb_state: (usize, usize, usize),
    title: String,
    pub layout_marker: bool,
    drawn_titles: Vec<String>,
    ime_area: (i32, i32, i32, i32),
    /// Short notice drawn in the middle of the terminal, when it was shown and for how long.
    osd: Option<(String, Instant, Duration)>,
}

impl TermWindow {
    pub fn new(window: Rc<Window>, fonts: &mut FontLibrary) -> Result<TermWindow, String> {
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface = softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let scale = window.scale_factor();
        let ui_family = fonts.ui_family.clone();
        let ui = fonts.set(&ui_family, UI_FONT_PT, scale);
        window.set_ime_allowed(true);
        Ok(TermWindow {
            window,
            _context: context,
            surface,
            frame: Vec::new(),
            tabs: Vec::new(),
            active: 0,
            width: size.width.max(1),
            height: size.height.max(1),
            scale,
            mods: ModifiersState::empty(),
            focused: true,
            mouse: MouseState::default(),
            menu: None,
            dialogs: Vec::new(),
            ui,
            tab_rects: Vec::new(),
            close_rects: Vec::new(),
            plus_rect: Rect::default(),
            remote_rect: Rect::default(),
            tab_hover: None,
            close_hover: None,
            plus_hover: false,
            remote_hover: false,
            voice: Phase::Off,
            voice_rect: Rect::default(),
            voice_hover: false,
            host: None,
            seq: 0,
            fullscreen: false,
            sb_state: (0, 0, 0),
            title: String::new(),
            layout_marker: false,
            drawn_titles: Vec::new(),
            ime_area: (0, 0, 0, 0),
            osd: None,
        })
    }

    pub fn s(&self, v: f64) -> i32 {
        (v * self.scale).round() as i32
    }

    /// Show a notice in the middle of the terminal that fades out by itself.
    pub fn show_osd(&mut self, text: String) {
        self.show_osd_for(text, OSD_SHOW);
    }

    /// A notice that stays for `show` before it fades, e.g. an error that needs reading.
    /// Lines are separated by `\n`.
    pub fn show_osd_for(&mut self, text: String, show: Duration) {
        self.osd = Some((text, Instant::now(), show));
        self.window.request_redraw();
    }

    pub fn hide_osd(&mut self) {
        if self.osd.take().is_some() {
            self.window.request_redraw();
        }
    }

    /// When the notice needs the next frame: at the start of the fade, then every frame.
    pub fn osd_wakeup(&self) -> Option<Instant> {
        let (_, shown, show) = self.osd.as_ref()?;
        let fade = *shown + *show;
        let now = Instant::now();
        Some(if now < fade { fade } else { now + Duration::from_millis(16) })
    }

    /// Whether the notice is fading (or gone) and needs a new frame.
    pub fn osd_due(&self) -> bool {
        self.osd.as_ref().is_some_and(|(_, shown, show)| shown.elapsed() >= *show)
    }

    fn draw_osd(&mut self, cv: &mut Canvas<'_>, fonts: &mut FontLibrary, theme: &Theme, area: Rect) {
        let Some((text, shown, show)) = &self.osd else { return };
        let age = shown.elapsed();
        if age >= *show + OSD_FADE {
            self.osd = None;
            return;
        }
        let fade = age.saturating_sub(*show).as_secs_f32() / OSD_FADE.as_secs_f32();
        let ui_family = fonts.ui_family.clone();
        let set = fonts.set(&ui_family, OSD_FONT_PT, self.scale);
        let (line_h, baseline) = {
            let f = fonts.get(set);
            (f.cell_h, f.baseline)
        };
        let (pad_x, pad_y) = (self.s(22.0), self.s(12.0));
        // Lines that do not fit in the terminal are cut with an ellipsis.
        let max_w = (area.w - 2 * pad_x - self.s(16.0)).max(1);
        let lines: Vec<String> = text.split('\n').map(|l| elide(fonts, set, l, max_w)).collect();
        let tw = lines.iter().map(|l| text_width(fonts, set, l)).max().unwrap_or(0);
        let (w, h) = (tw + 2 * pad_x, lines.len() as i32 * line_h + 2 * pad_y);
        let r = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h);
        cv.opacity = ((1.0 - fade) * 255.0) as u32;
        cv.round_rect(r, self.s(8.0) as f32, theme.menu_bg, 235);
        for (i, line) in lines.iter().enumerate() {
            let x = r.x + (w - text_width(fonts, set, line)) / 2;
            draw_text(cv, fonts, set, x, r.y + pad_y + i as i32 * line_h + baseline, line, theme.text);
        }
        cv.opacity = 255;
    }

    pub fn active_tab(&self) -> Option<&Session> {
        self.tabs.get(self.active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Session> {
        self.tabs.get_mut(self.active)
    }

    pub fn tab_bar_height(&self, cfg: &Config, fonts: &FontLibrary) -> i32 {
        let visible = match cfg.tab_bar {
            TabBarMode::Always => true,
            // Shown while voice mode is on, since its color tells that it is.
            TabBarMode::Auto => self.tabs.len() > 1 || self.voice != Phase::Off,
            TabBarMode::Never => false,
        };
        if visible && !self.fullscreen_hides_tabs() { fonts.get(self.ui).cell_h + self.s(16.0) } else { 0 }
    }

    fn fullscreen_hides_tabs(&self) -> bool {
        false
    }

    pub fn layout(&self, cfg: &Config, fonts: &FontLibrary) -> Layout {
        let (w, h) = (self.width as i32, self.height as i32);
        let bar_h = self.tab_bar_height(cfg, fonts);
        let sb_w = if cfg.show_scrollbar { self.s(10.0).max(6) } else { 0 };
        let pad = self.s(3.0);
        let content_h = (h - bar_h).max(0);
        let (bar_y, content_y) = match cfg.tab_bar_position {
            TabBarPosition::Top => (0, bar_h),
            TabBarPosition::Bottom => (content_h, 0),
        };
        Layout {
            tab_bar: Rect::new(0, bar_y, w, bar_h),
            term: Rect::new(pad, content_y + pad, (w - sb_w - 2 * pad).max(1), (content_h - 2 * pad).max(1)),
            scrollbar: Rect::new(w - sb_w, content_y, sb_w, content_h),
        }
    }

    /// Grid dimensions for a font set in this window.
    pub fn grid_for(&self, cfg: &Config, fonts: &FontLibrary, set: SetId) -> (GridSize, (u16, u16)) {
        let f = fonts.get(set);
        let term = self.layout(cfg, fonts).term;
        let cols = (term.w / f.cell_w).max(2) as usize;
        let rows = (term.h / f.cell_h).max(1) as usize;
        (GridSize { cols, rows }, (f.cell_w as u16, f.cell_h as u16))
    }

    /// Recompute the grid size of every tab (after resize, font or tab bar changes).
    pub fn relayout(&mut self, cfg: &Config, fonts: &mut FontLibrary) {
        for i in 0..self.tabs.len() {
            let set = fonts.set(&self.tabs[i].font_family, self.tabs[i].font_size, self.scale);
            let (size, cell) = self.grid_for(cfg, fonts, set);
            self.tabs[i].resize(size, cell);
        }
    }

    pub fn set_scale(&mut self, scale: f64, fonts: &mut FontLibrary) {
        self.scale = scale;
        let ui_family = fonts.ui_family.clone();
        self.ui = fonts.set(&ui_family, UI_FONT_PT, scale);
        self.menu = None;
    }

    /// Convert a pixel position into a viewport cell (column, row, side), clamped to the grid.
    pub fn cell_at(&self, cfg: &Config, fonts: &mut FontLibrary, x: f64, y: f64) -> Option<(usize, usize, Side)> {
        let tab = self.active_tab()?;
        let set = fonts.set(&tab.font_family, tab.font_size, self.scale);
        let f = fonts.get(set);
        let term = self.layout(cfg, fonts).term;
        let (cw, ch) = (f.cell_w as f64, f.cell_h as f64);
        let rx = (x - term.x as f64).max(0.0);
        let ry = (y - term.y as f64).max(0.0);
        let col = ((rx / cw) as usize).min(tab.size.cols.saturating_sub(1));
        let row = ((ry / ch) as usize).min(tab.size.rows.saturating_sub(1));
        let side = if rx - col as f64 * cw < cw / 2.0 { Side::Left } else { Side::Right };
        Some((col, row, side))
    }

    /// Terminal grid point for a viewport cell.
    pub fn grid_point(&self, col: usize, row: usize) -> Point {
        let offset = self.active_tab().map_or(0, |t| t.term.lock().grid().display_offset());
        Point::new(Line(row as i32 - offset as i32), Column(col))
    }

    pub fn tab_index_at(&self, x: f64, y: f64) -> Option<usize> {
        self.tab_rects.iter().position(|r| r.contains(x, y))
    }

    /// Whether a tab title derived from the running process changed since the last frame.
    pub fn titles_changed(&self) -> bool {
        self.tabs.len() != self.drawn_titles.len()
            || self.tabs.iter().zip(&self.drawn_titles).any(|(t, d)| t.title() != *d)
    }

    /// KWin can only see the process id and caption, not the winit window id.
    pub fn mark_layout(&mut self, marker: Option<&str>) {
        self.layout_marker = marker.is_some();
        if let Some(title) = marker {
            self.window.set_title(title);
        } else {
            self.title.clear();
            self.update_title();
        }
    }

    pub fn update_title(&mut self) {
        if self.layout_marker {
            return;
        }
        let app = match &self.host {
            Some(h) => format!("zemterm @ {h}"),
            None => "zemterm".into(),
        };
        let title = match self.active_tab() {
            Some(t) => format!("{} — {app}", t.title()),
            None => app,
        };
        if title != self.title {
            self.window.set_title(&title);
            self.title = title;
        }
    }

    pub fn thumb_rect(&self, sb: Rect) -> Option<Rect> {
        let (history, offset, rows) = self.sb_state;
        if history == 0 || sb.h <= 0 {
            return None;
        }
        let total = (rows + history) as f64;
        let min_h = self.s(24.0) as f64;
        let th = (sb.h as f64 * rows as f64 / total).max(min_h).min(sb.h as f64);
        let range = sb.h as f64 - th;
        let y = sb.y as f64 + range * (history - offset.min(history)) as f64 / history as f64;
        Some(Rect::new(sb.x, y.round() as i32, sb.w, th.round() as i32))
    }

    /// Display offset for a scrollbar thumb top at `y`.
    pub fn offset_for_thumb(&self, sb: Rect, thumb_top: f64) -> usize {
        let (history, _, rows) = self.sb_state;
        let total = (rows + history) as f64;
        let min_h = self.s(24.0) as f64;
        let th = (sb.h as f64 * rows as f64 / total).max(min_h).min(sb.h as f64);
        let range = (sb.h as f64 - th).max(1.0);
        let frac = ((thumb_top - sb.y as f64) / range).clamp(0.0, 1.0);
        history - (frac * history as f64).round() as usize
    }

    pub fn render(&mut self, fonts: &mut FontLibrary, cfg: &Config, pal: &Palette, theme: &Theme) {
        let (w, h) = (self.width.max(1), self.height.max(1));
        let n = (w * h) as usize;
        if self.frame.len() != n {
            self.frame = vec![0; n];
        }
        let mut frame = std::mem::take(&mut self.frame);
        {
            let mut cv = Canvas::new(&mut frame, w as i32, h as i32);
            self.paint(&mut cv, fonts, cfg, pal, theme);
        }
        if self.surface.resize(NonZeroU32::new(w).unwrap(), NonZeroU32::new(h).unwrap()).is_ok()
            && let Ok(mut buf) = self.surface.buffer_mut()
            && buf.len() == frame.len()
        {
            // The top byte is unused in XRGB8888, but some compositors (seen on KDE
            // Wayland) treat it as alpha: 0 makes the window transparent, and since
            // it claims to be opaque, frames then pile up into white. Send it opaque.
            for (dst, src) in buf.iter_mut().zip(&frame) {
                *dst = src | 0xff00_0000;
            }
            self.window.pre_present_notify();
            let _ = buf.present();
        }
        self.frame = frame;
        self.update_title();
    }

    fn paint(&mut self, cv: &mut Canvas<'_>, fonts: &mut FontLibrary, cfg: &Config, pal: &Palette, theme: &Theme) {
        let lay = self.layout(cfg, fonts);
        cv.fill(cv.bounds(), pal.bg());

        if let Some(tab) = self.tabs.get(self.active) {
            let set = fonts.set(&tab.font_family, tab.font_size, self.scale);
            let snap = snapshot(&tab.term.lock(), pal, cfg.bold_is_bright, tab.size);
            self.sb_state = (snap.history, snap.display_offset, snap.rows);
            let term_area = Rect::new(lay.term.x, lay.term.y, lay.scrollbar.x - lay.term.x, lay.term.h + self.s(3.0));
            cv.set_clip(term_area);
            let ime = draw_terminal(cv, fonts, set, lay.term, &snap, pal, self.focused);
            cv.reset_clip();
            if let Some(area) = ime
                && area != self.ime_area
            {
                self.ime_area = area;
                self.window.set_ime_cursor_area(
                    PhysicalPosition::new(area.0, area.1),
                    PhysicalSize::new(area.2 as u32, area.3 as u32),
                );
            }
            self.draw_scrollbar(cv, theme, pal, lay.scrollbar);
        }

        let bottom = cfg.tab_bar_position == TabBarPosition::Bottom;
        self.draw_tab_bar(cv, fonts, theme, pal, lay.tab_bar, bottom);
        if lay.tab_bar.h == 0 && self.voice != Phase::Off {
            // No tab bar to color: a line in its place, over the terminal's padding.
            let h = self.s(3.0).max(2);
            let y = if bottom { self.height as i32 - h } else { 0 };
            cv.fill(Rect::new(0, y, self.width as i32, h), pal.voice_bar);
        }
        self.draw_osd(cv, fonts, theme, lay.term);

        let bounds = cv.bounds();
        let ui = self.ui;
        let scale = self.scale;
        for d in &mut self.dialogs {
            let mut ctx = Ctx { fonts, ui, theme, term_colors: (pal.fg(), pal.bg()), scale, bounds };
            d.draw(cv, &mut ctx);
        }
        if let Some(menu) = &self.menu {
            menu.draw(cv, fonts, theme);
        }
    }

    fn draw_scrollbar(&self, cv: &mut Canvas<'_>, theme: &Theme, pal: &Palette, sb: Rect) {
        if sb.w <= 0 || sb.h <= 0 {
            return;
        }
        cv.fill(sb, mix(pal.bg(), 0xffffff, 10));
        if let Some(th) = self.thumb_rect(sb) {
            // The scrollbar belongs to the terminal, so it follows the terminal colors.
            let color =
                if self.mouse.sb_drag.is_some() { theme.scrollbar_thumb_active } else { mix(pal.bg(), pal.fg(), 80) };
            let m = self.s(2.0);
            cv.fill(Rect::new(th.x + m, th.y + m, th.w - 2 * m, th.h - 2 * m), color);
        }
    }

    fn draw_tab_bar(
        &mut self,
        cv: &mut Canvas<'_>,
        fonts: &mut FontLibrary,
        theme: &Theme,
        pal: &Palette,
        bar: Rect,
        bottom: bool,
    ) {
        self.tab_rects.clear();
        self.close_rects.clear();
        self.plus_rect = Rect::default();
        self.remote_rect = Rect::default();
        self.voice_rect = Rect::default();
        self.drawn_titles = self.tabs.iter().map(Session::title).collect();
        if bar.h <= 0 {
            return;
        }
        let voice_on = self.voice != Phase::Off;
        let vc = pal.voice_bar;
        cv.fill(bar, if voice_on { vc } else { theme.bar_bg });
        // Gap between the tabs and the window edge; tabs touch the terminal area.
        let top = self.s(4.0);
        let tab_y = if bottom { bar.y } else { bar.y + top };
        let plus_w = bar.h - top;
        let arrow_w = self.s(16.0);
        let mic_w = plus_w - self.s(4.0);
        let avail = bar.w - plus_w - arrow_w - mic_w - self.s(16.0);
        // Buttons on the voice color get light icons.
        let icon = if voice_on { mix(0xffffff, vc, 40) } else { theme.text_dim };
        let button_hover = if voice_on { mix(vc, 0xffffff, 45) } else { theme.tab_hover_bg };
        let close_sz = self.s(16.0);
        let (pad, dot_w) = (self.s(10.0), self.s(12.0));
        let ui = self.ui;
        // Each tab is as wide as its title and close button, like in Konsole. Titles are
        // measured in bold so that activating a tab does not change its width.
        let mut widths: Vec<i32> = self
            .tabs
            .iter()
            .zip(&self.drawn_titles)
            .map(|(tab, title)| {
                let dot = if tab.bell || tab.activity { dot_w } else { 0 };
                let w = pad + dot + text_width_styled(fonts, ui, title, BOLD) + self.s(12.0) + close_sz + 1;
                w.clamp(self.s(60.0), self.s(250.0))
            })
            .collect();
        fit_widths(&mut widths, avail);
        let mut tab_x = bar.x;
        for (i, width) in widths.into_iter().enumerate() {
            let r = Rect::new(tab_x, tab_y, width - 1, bar.h - top);
            tab_x += width;
            let active = i == self.active;
            let hovered = self.tab_hover == Some(i);
            let root = self.tabs[i].root;
            // An active tab without its own color merges with the terminal below it.
            let on_term = active && theme.tab_active_bg.is_none();
            let red = pal.root_tab;
            let (fg, fg_dim) = if root {
                (if active { 0xffffff } else { mix(0xffffff, red, 50) }, mix(red, 0xffffff, 200))
            } else if on_term {
                (pal.fg(), mix(pal.bg(), pal.fg(), 170))
            } else if voice_on && !active {
                (mix(0xffffff, vc, 40), mix(0xffffff, vc, 90))
            } else {
                (if active { theme.text } else { theme.text_dim }, theme.text_dim)
            };
            let bg = match (root, active, hovered) {
                (true, true, _) => red,
                (true, false, true) => mix(red, theme.bar_bg, 40),
                (true, false, false) => mix(red, theme.bar_bg, 80),
                (false, true, _) => theme.tab_active_bg.unwrap_or(pal.bg()),
                (false, false, true) if voice_on => button_hover,
                (false, false, false) if voice_on => mix(vc, 0x000000, 55),
                (false, false, true) => theme.tab_hover_bg,
                (false, false, false) => theme.tab_bg,
            };
            cv.fill(r, bg);
            if active {
                let lh = self.s(3.0).max(3);
                let ly = if bottom { r.bottom() - lh } else { r.y };
                let line = if root { mix(red, 0xffffff, 150) } else { theme.accent };
                cv.fill(Rect::new(r.x, ly, r.w, lh), line);
            }
            let cr = Rect::new(r.right() - self.s(8.0) - close_sz, r.y + (r.h - close_sz) / 2, close_sz, close_sz);
            let tab = &self.tabs[i];
            let mut x = r.x + pad;
            if tab.bell || tab.activity {
                let color = if tab.bell { 0xf67400 } else { theme.accent };
                cv.disc(x as f32 + 3.0 * self.scale as f32, (r.y + r.h / 2) as f32, 3.0 * self.scale as f32, color);
                x += dot_w;
            }
            let color = fg;
            let title = &self.drawn_titles[i];
            let tr = Rect::new(x, r.y, (cr.x - self.s(4.0) - x).max(0), r.h);
            draw_text_in_styled(cv, fonts, ui, tr, title, color, false, if active { BOLD } else { 0 });
            if self.close_hover == Some(i) {
                cv.disc(
                    cr.x as f32 + close_sz as f32 / 2.0,
                    cr.y as f32 + close_sz as f32 / 2.0,
                    close_sz as f32 / 2.0,
                    if root { mix(red, 0x000000, 90) } else { 0xda4453 },
                );
            }
            let m = close_sz as f32 * 0.3;
            let (x0, y0) = (cr.x as f32 + m, cr.y as f32 + m);
            let (x1, y1) = (cr.right() as f32 - m, cr.bottom() as f32 - m);
            let lw = 1.3 * self.scale as f32;
            let c = if self.close_hover == Some(i) { 0xffffff } else { fg_dim };
            cv.line(x0, y0, x1, y1, lw, c);
            cv.line(x1, y0, x0, y1, lw, c);
            self.tab_rects.push(r);
            self.close_rects.push(cr);
        }
        let px = tab_x + self.s(3.0);
        self.plus_rect = Rect::new(px, tab_y + self.s(2.0), plus_w - self.s(4.0), bar.h - top - self.s(4.0));
        if self.plus_hover {
            cv.fill(self.plus_rect, button_hover);
        }
        let (cx, cy) = (
            self.plus_rect.x as f32 + self.plus_rect.w as f32 / 2.0,
            self.plus_rect.y as f32 + self.plus_rect.h as f32 / 2.0,
        );
        let s = 5.0 * self.scale as f32;
        let lw = 1.5 * self.scale as f32;
        cv.line(cx - s, cy, cx + s, cy, lw, icon);
        cv.line(cx, cy - s, cx, cy + s, lw, icon);

        let p = self.plus_rect;
        self.remote_rect = Rect::new(p.right(), p.y, arrow_w, p.h);
        if self.remote_hover {
            cv.fill(self.remote_rect, button_hover);
        }
        let (ax, ay) = (self.remote_rect.x as f32 + arrow_w as f32 / 2.0, cy);
        let a = 3.5 * self.scale as f32;
        let lw = 1.3 * self.scale as f32;
        cv.line(ax - a, ay - a / 2.0, ax, ay + a / 2.0, lw, icon);
        cv.line(ax, ay + a / 2.0, ax + a, ay - a / 2.0, lw, icon);

        // Voice mode button at the right end.
        let mr = Rect::new(bar.right() - self.s(6.0) - mic_w, p.y, mic_w, p.h);
        self.voice_rect = mr;
        let radius = self.s(4.0) as f32;
        if self.voice_hover {
            cv.round_rect(mr, radius, button_hover, 255);
        } else if voice_on {
            cv.round_rect(mr, radius, mix(vc, 0x000000, 70), 255);
        }
        let capsule = match self.voice {
            Phase::Off => theme.text_dim,
            Phase::Listening => 0xffffff,
            Phase::Hearing => 0xff6b6b,
            Phase::Working => 0xffc04d,
        };
        self.draw_mic(cv, mr, icon, capsule);
    }

    /// A microphone: a capsule in a U-shaped holder on a stand.
    fn draw_mic(&self, cv: &mut Canvas<'_>, r: Rect, color: u32, capsule: u32) {
        let u = self.scale as f32;
        let cx = r.x as f32 + r.w as f32 / 2.0;
        let cy = r.y as f32 + r.h as f32 / 2.0 + u;
        let body = Rect::new(
            (cx - 3.0 * u).round() as i32,
            (cy - 8.0 * u).round() as i32,
            (6.0 * u).round() as i32,
            (10.0 * u).round() as i32,
        );
        cv.round_rect(body, 3.0 * u, capsule, 255);
        let lw = 1.4 * u;
        let (ox, oy, rad) = (cx, cy - 1.5 * u, 5.0 * u);
        let (from, to) = (-0.35f32, std::f32::consts::PI + 0.35);
        let steps = 12;
        let mut prev = (ox + rad * from.cos(), oy + rad * from.sin());
        for i in 1..=steps {
            let a = from + (to - from) * i as f32 / steps as f32;
            let next = (ox + rad * a.cos(), oy + rad * a.sin());
            cv.line(prev.0, prev.1, next.0, next.1, lw, color);
            prev = next;
        }
        cv.line(cx, oy + rad, cx, cy + 6.0 * u, lw, color);
        cv.line(cx - 3.0 * u, cy + 6.0 * u, cx + 3.0 * u, cy + 6.0 * u, lw, color);
    }
}

/// Shrink tab widths to fit in `avail`, taking space from the widest tabs first.
fn fit_widths(widths: &mut [i32], avail: i32) {
    let total: i32 = widths.iter().sum();
    if total <= avail || widths.is_empty() {
        return;
    }
    let mut sorted = widths.to_vec();
    sorted.sort_unstable();
    let mut left = avail;
    let mut cap = 0;
    for (k, &w) in sorted.iter().enumerate() {
        let rest = (sorted.len() - k) as i32;
        if w * rest > left {
            cap = (left / rest).max(2);
            break;
        }
        left -= w;
    }
    for w in widths.iter_mut() {
        *w = (*w).min(cap);
    }
}

/// Draw the terminal grid. Returns the cursor rect for IME placement.
fn draw_terminal(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    area: Rect,
    snap: &Snap,
    pal: &Palette,
    focused: bool,
) -> Option<(i32, i32, i32, i32)> {
    let (cw, ch, base, ulp, ult, stp) = {
        let f = fonts.get(set);
        (f.cell_w, f.cell_h, f.baseline, f.underline_pos, f.underline_thickness, f.strike_pos)
    };
    let default_bg = pal.bg();
    let cols = snap.cols;

    // Backgrounds first so glyph overhang is not overdrawn by neighbouring cells.
    for row in 0..snap.rows {
        let y = area.y + row as i32 * ch;
        let mut col = 0;
        while col < cols {
            let bg = snap.cells[row * cols + col].bg;
            let start = col;
            while col < cols && snap.cells[row * cols + col].bg == bg {
                col += 1;
            }
            if bg != default_bg {
                cv.fill(Rect::new(area.x + start as i32 * cw, y, (col - start) as i32 * cw, ch), bg);
            }
        }
    }

    for row in 0..snap.rows {
        let y = area.y + row as i32 * ch;
        for col in 0..cols {
            let cell = &snap.cells[row * cols + col];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let span = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let r = Rect::new(area.x + col as i32 * cw, y, cw * span, ch);
            let style = style_of(cell.flags);
            if cell.c != ' ' && cell.c != '\t' && cell.c != '\0' {
                draw_char(cv, fonts, set, cell.c, style, cell.fg, cell.bg, r, base);
            }
            if let Some(zw) = &cell.zw {
                for &z in zw {
                    draw_char(cv, fonts, set, z, style, cell.fg, cell.bg, r, base);
                }
            }
            draw_decorations(cv, cell, r, ulp, ult, stp);
        }
    }

    let (col, row, shape) = snap.cursor?;
    let cell = &snap.cells[row * cols + col];
    let span = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
    let r = Rect::new(area.x + col as i32 * cw, area.y + row as i32 * ch, cw * span, ch);
    let ccolor = pal.cursor.unwrap_or(cell.fg);
    let thick = ((cw as f32 / 8.0).round() as i32).max(2);
    if !focused {
        cv.outline(r, ccolor, 1);
    } else {
        match shape {
            CursorShape::Block => {
                cv.fill(r, ccolor);
                let text = if cell.bg == ccolor { pal.bg() } else { cell.bg };
                if cell.c != ' ' && cell.c != '\0' {
                    let saved = cv.clip();
                    cv.set_clip(r.intersect(&saved));
                    draw_char(cv, fonts, set, cell.c, style_of(cell.flags), text, ccolor, r, base);
                    cv.set_clip(saved);
                }
            },
            CursorShape::Underline => cv.fill(Rect::new(r.x, r.bottom() - thick, r.w, thick), ccolor),
            CursorShape::Beam => cv.fill(Rect::new(r.x, r.y, thick, r.h), ccolor),
            CursorShape::HollowBlock => cv.outline(r, ccolor, 1),
            CursorShape::Hidden => {},
        }
    }
    Some((r.x, r.y, r.w, r.h))
}

fn style_of(flags: Flags) -> u8 {
    let mut s = 0;
    if flags.contains(Flags::BOLD) {
        s |= BOLD;
    }
    if flags.contains(Flags::ITALIC) {
        s |= ITALIC;
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn draw_char(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    c: char,
    style: u8,
    fg: u32,
    bg: u32,
    r: Rect,
    baseline: i32,
) {
    if boxdraw::draw(cv, c, r, fg, bg) {
        return;
    }
    match fonts.glyph(set, c, style) {
        Some(g) => {
            if g.width == 0 {
                return;
            }
            let off = if g.advance > 0.0 { ((r.w as f32 - g.advance) / 2.0).round() as i32 } else { 0 };
            let off = off.max(-g.left.max(0)).min(r.w / 2);
            cv.glyph(&g, r.x + off + g.left, r.y + baseline - g.top, fg);
        },
        None if !c.is_whitespace() && !c.is_control() => cv.outline(r.inset(2), fg, 1),
        None => {},
    }
}

fn draw_decorations(cv: &mut Canvas<'_>, cell: &CellSnap, r: Rect, ulp: i32, ult: i32, stp: i32) {
    let f = cell.flags;
    if f.intersects(Flags::ALL_UNDERLINES) {
        let y = r.y + ulp;
        let c = cell.ul;
        if f.contains(Flags::DOUBLE_UNDERLINE) {
            let y2 = (y + ult * 2).min(r.bottom() - ult);
            let y1 = (y2 - ult * 2).max(r.y);
            cv.fill(Rect::new(r.x, y1, r.w, ult), c);
            cv.fill(Rect::new(r.x, y2, r.w, ult), c);
        } else if f.contains(Flags::UNDERCURL) {
            let amp = (ult as f32 * 1.2).max(1.0);
            let period = (r.h as f32 / 2.5).max(4.0);
            let base = (y as f32).min((r.bottom() - ult) as f32 - amp);
            for dx in 0..r.w {
                let phase = ((r.x + dx) as f32 / period) * std::f32::consts::TAU;
                let yy = base + amp * phase.sin();
                cv.fill(Rect::new(r.x + dx, yy.round() as i32, 1, ult), c);
            }
        } else if f.contains(Flags::DOTTED_UNDERLINE) {
            let step = (ult * 2).max(2);
            let mut x = r.x;
            while x < r.right() {
                cv.fill(Rect::new(x, y, ult, ult), c);
                x += step;
            }
        } else if f.contains(Flags::DASHED_UNDERLINE) {
            let dash = (r.w / 2).max(2);
            cv.fill(Rect::new(r.x, y, dash, ult), c);
        } else {
            cv.fill(Rect::new(r.x, y, r.w, ult), c);
        }
    }
    if f.contains(Flags::STRIKEOUT) {
        cv.fill(Rect::new(r.x, r.y + stp, r.w, ult), cell.fg);
    }
}

pub fn term_mode(tab: &Session) -> TermMode {
    *tab.term.lock().mode()
}

#[cfg(test)]
mod tests {
    use super::fit_widths;

    #[test]
    fn tab_widths_fit() {
        let mut w = vec![80, 120, 250];
        fit_widths(&mut w, 1000);
        assert_eq!(w, [80, 120, 250]);
        // The widest tabs shrink first.
        fit_widths(&mut w, 400);
        assert_eq!(w, [80, 120, 200]);
        fit_widths(&mut w, 300);
        assert_eq!(w, [80, 110, 110]);
        // Ends with equal widths.
        let mut w = vec![100; 10];
        fit_widths(&mut w, 500);
        assert_eq!(w, [50; 10]);
    }
}
