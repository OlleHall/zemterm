//! What a terminal shows, as the bytes that make a fresh terminal show the same: screen,
//! scrollback, modes, cursor, colours and titles. zemterm-agent keeps an emulator per tab on
//! the host and sends this when a window shows the tab again (see `agent/src/server.rs`).
//!
//! Shared by both programs (`#[path]` include in the agent).

use std::fmt::Write as _;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor};

/// Cursor style of the host's emulator while no program has chosen one (none can choose
/// this), so that the tab keeps its own default.
pub const UNSET_CURSOR: CursorStyle = CursorStyle { shape: CursorShape::HollowBlock, blinking: true };

/// Titles set by the programs of the terminal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Titles {
    /// `OSC 0/2`.
    pub window: Option<String>,
    /// `OSC 30` (see `TitleScanner`).
    pub tab: Option<String>,
}

/// The bytes that turn a terminal of the same size into `term`. Starts with a reset, so an
/// earlier picture is replaced. Needs `&mut` only to look at the main screen while the
/// alternate one is shown; `term` is the same afterwards.
pub fn snapshot<T: EventListener>(term: &mut Term<T>, titles: &Titles) -> Vec<u8> {
    let mut out = String::from("\x1bc");
    if term.mode().contains(TermMode::ALT_SCREEN) {
        // The main screen is out of reach behind the alternate one: swap, read, swap back.
        let alt = term.grid().clone();
        term.swap_alt();
        write_grid(&mut out, term.grid(), true);
        let main_cursor = term.grid().cursor.point;
        term.swap_alt();
        *term.grid_mut() = alt;
        cup(&mut out, main_cursor.line.0, main_cursor.column.0);
        out.push_str("\x1b[?1049h");
        write_grid(&mut out, term.grid(), false);
    } else {
        write_grid(&mut out, term.grid(), true);
    }
    write_modes(&mut out, term);
    let colors = term.colors();
    for i in 0..256 {
        if let Some(c) = colors[i] {
            let _ = write!(out, "\x1b]4;{i};rgb:{:02x}/{:02x}/{:02x}\x07", c.r, c.g, c.b);
        }
    }
    for (i, osc) in [(NamedColor::Foreground, 10), (NamedColor::Background, 11), (NamedColor::Cursor, 12)] {
        if let Some(c) = colors[i] {
            let _ = write!(out, "\x1b]{osc};rgb:{:02x}/{:02x}/{:02x}\x07", c.r, c.g, c.b);
        }
    }
    if let Some(t) = &titles.window {
        let _ = write!(out, "\x1b]2;{}\x07", clean_title(t));
    }
    if let Some(t) = &titles.tab {
        let _ = write!(out, "\x1b]30;{}\x07", clean_title(t));
    }
    let style = term.cursor_style();
    if style != UNSET_CURSOR {
        let n = match style.shape {
            CursorShape::Block => Some(2),
            CursorShape::Underline => Some(4),
            CursorShape::Beam => Some(6),
            _ => None,
        };
        if let Some(n) = n {
            let _ = write!(out, "\x1b[{} q", n - style.blinking as u8);
        }
    }
    let cursor = &term.grid().cursor;
    cup(&mut out, cursor.point.line.0, cursor.point.column.0);
    let mut pen = Pen::default();
    pen.set(&mut out, &cursor.template);
    out.into_bytes()
}

fn cup(out: &mut String, line: i32, column: usize) {
    let _ = write!(out, "\x1b[{};{}H", line.max(0) + 1, column + 1);
}

/// Control characters would end the sequence early.
fn clean_title(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).collect()
}

/// The lines of `grid` from the top, with the scrollback when `history`. Lines that wrapped
/// are written to wrap again, so they stay one line when the window is resized.
fn write_grid(out: &mut String, grid: &Grid<Cell>, history: bool) {
    let top = if history { -(grid.history_size() as i32) } else { 0 };
    let bottom = grid.screen_lines() as i32 - 1;
    let cols = grid.columns();
    let mut pen = Pen::default();
    out.push_str("\x1b[H\x1b[0m");
    for line in top..=bottom {
        let row = &grid[Line(line)];
        // A wrapped line is written to the end, so the next one continues it; only the main
        // screen is written that way (on the alternate one, autowrap may be off).
        let wraps = history && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let end = if wraps { cols } else { (0..cols).rev().find(|&c| !blank(&row[Column(c)])).map_or(0, |c| c + 1) };
        for col in 0..end {
            let cell = &row[Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            pen.set(out, cell);
            out.push(if cell.c.is_control() { ' ' } else { cell.c });
            if let Some(zw) = cell.zerowidth() {
                out.extend(zw.iter());
            }
        }
        if line != bottom && !wraps {
            // Blank cells after the text keep their colour only up to here.
            if pen.bg != Color::Named(NamedColor::Background) {
                pen.set(out, &Cell::default());
            }
            out.push_str("\r\n");
        }
    }
    pen.set(out, &Cell::default());
}

/// An empty cell that need not be written at the end of a line.
fn blank(cell: &Cell) -> bool {
    cell.c == ' '
        && cell.bg == Color::Named(NamedColor::Background)
        && !cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        && cell.extra.is_none()
}

fn write_modes<T>(out: &mut String, term: &Term<T>) {
    let mode = *term.mode();
    let private = [
        (TermMode::APP_CURSOR, 1, true),
        (TermMode::ORIGIN, 6, true),
        (TermMode::LINE_WRAP, 7, false),
        (TermMode::MOUSE_REPORT_CLICK, 1000, true),
        (TermMode::MOUSE_DRAG, 1002, true),
        (TermMode::MOUSE_MOTION, 1003, true),
        (TermMode::FOCUS_IN_OUT, 1004, true),
        (TermMode::UTF8_MOUSE, 1005, true),
        (TermMode::SGR_MOUSE, 1006, true),
        (TermMode::ALTERNATE_SCROLL, 1007, false),
        (TermMode::URGENCY_HINTS, 1042, false),
        (TermMode::BRACKETED_PASTE, 2004, true),
        (TermMode::SHOW_CURSOR, 25, false),
    ];
    // Only what differs from a fresh terminal: `set` is the value that has to be sent.
    for (flag, n, set) in private {
        if mode.contains(flag) == set {
            let _ = write!(out, "\x1b[?{n}{}", if set { 'h' } else { 'l' });
        }
    }
    if mode.contains(TermMode::INSERT) {
        out.push_str("\x1b[4h");
    }
    if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
        out.push_str("\x1b[20h");
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        out.push_str("\x1b=");
    }
    let keyboard = [
        (TermMode::DISAMBIGUATE_ESC_CODES, 1),
        (TermMode::REPORT_EVENT_TYPES, 2),
        (TermMode::REPORT_ALTERNATE_KEYS, 4),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
        (TermMode::REPORT_ASSOCIATED_TEXT, 16),
    ];
    let flags: u32 = keyboard.iter().filter(|(f, _)| mode.contains(*f)).map(|(_, v)| v).sum();
    if flags != 0 {
        let _ = write!(out, "\x1b[>{flags}u");
    }
}

/// The attributes the receiving terminal writes with, to send only changes.
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
    underline: Option<Color>,
    link: Option<Hyperlink>,
}

impl Default for Pen {
    fn default() -> Pen {
        Pen {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
            underline: None,
            link: None,
        }
    }
}

/// Flags that SGR sets.
const STYLE: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

impl Pen {
    fn set(&mut self, out: &mut String, cell: &Cell) {
        let flags = cell.flags & STYLE;
        let underline = cell.underline_color();
        if (self.fg, self.bg, self.flags, self.underline) != (cell.fg, cell.bg, flags, underline) {
            out.push_str("\x1b[0");
            let codes = [
                (Flags::BOLD, "1"),
                (Flags::DIM, "2"),
                (Flags::ITALIC, "3"),
                (Flags::UNDERLINE, "4"),
                (Flags::DOUBLE_UNDERLINE, "4:2"),
                (Flags::UNDERCURL, "4:3"),
                (Flags::DOTTED_UNDERLINE, "4:4"),
                (Flags::DASHED_UNDERLINE, "4:5"),
                (Flags::INVERSE, "7"),
                (Flags::HIDDEN, "8"),
                (Flags::STRIKEOUT, "9"),
            ];
            for (f, code) in codes {
                if flags.contains(f) {
                    out.push(';');
                    out.push_str(code);
                }
            }
            color(out, cell.fg, 30, 90, 38);
            color(out, cell.bg, 40, 100, 48);
            if let Some(c) = underline {
                color(out, c, 58, 58, 58);
            }
            out.push('m');
            (self.fg, self.bg, self.flags, self.underline) = (cell.fg, cell.bg, flags, underline);
        }
        let link = cell.hyperlink();
        if link != self.link {
            match &link {
                Some(l) => {
                    let _ = write!(out, "\x1b]8;id={};{}\x1b\\", clean_title(l.id()), clean_title(l.uri()));
                },
                None => out.push_str("\x1b]8;;\x1b\\"),
            }
            self.link = link;
        }
    }
}

/// `;n` for a colour: `base + i` for the eight colours, `bright + i` for their bright
/// variants (none for the underline, which uses `ext;5;i` for them), `ext;5;i` or
/// `ext;2;r;g;b` otherwise. Default colours add nothing (`0` reset them).
fn color(out: &mut String, c: Color, base: u8, bright: u8, ext: u8) {
    let index = match c {
        Color::Spec(rgb) => {
            let _ = write!(out, ";{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b);
            return;
        },
        Color::Indexed(i) => i as usize,
        Color::Named(n) => {
            let n = n as usize;
            let dim = NamedColor::DimBlack as usize;
            match n {
                0..=15 => n,
                _ if (dim..dim + 8).contains(&n) => n - dim,
                _ => return,
            }
        },
    };
    match index {
        0..=7 if base != ext => {
            let _ = write!(out, ";{}", base as usize + index);
        },
        8..=15 if base != ext => {
            let _ = write!(out, ";{}", bright as usize + index - 8);
        },
        _ => {
            let _ = write!(out, ";{ext};5;{index}");
        },
    }
}

/// Picks `OSC 30 ; title (BEL | ST)` out of the output stream. The emulator ignores this
/// Konsole extension, so the bytes are only observed, not removed.
#[derive(Default)]
pub struct TitleScanner {
    state: ScanState,
    num: u32,
    text: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    Esc,
    Number,
    Text,
    TextEsc,
}

const MAX_TITLE: usize = 1024;

impl TitleScanner {
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if self.state == ScanState::Ground {
                match bytes[i..].iter().position(|&b| b == 0x1b) {
                    Some(p) => i += p,
                    None => break,
                }
            }
            let b = bytes[i];
            i += 1;
            self.state = match self.state {
                ScanState::Ground => ScanState::Esc,
                ScanState::Esc if b == b']' => {
                    self.num = 0;
                    ScanState::Number
                },
                ScanState::Number if b.is_ascii_digit() && self.num < 1000 => {
                    self.num = self.num * 10 + (b - b'0') as u32;
                    ScanState::Number
                },
                ScanState::Number if b == b';' && self.num == 30 => {
                    self.text.clear();
                    ScanState::Text
                },
                ScanState::Text if b == 0x07 => {
                    out.push(String::from_utf8_lossy(&self.text).into_owned());
                    ScanState::Ground
                },
                ScanState::Text if b == 0x1b => ScanState::TextEsc,
                ScanState::Text if b == 0x18 || b == 0x1a || self.text.len() >= MAX_TITLE => ScanState::Ground,
                ScanState::Text => {
                    self.text.push(b);
                    ScanState::Text
                },
                ScanState::TextEsc if b == b'\\' => {
                    out.push(String::from_utf8_lossy(&self.text).into_owned());
                    ScanState::Ground
                },
                // Anything else aborts; an ESC may start the next sequence.
                _ if b == 0x1b => ScanState::Esc,
                _ => ScanState::Ground,
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::{Event, VoidListener};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    use std::sync::{Arc, Mutex};

    struct Size(usize, usize);

    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);

    impl EventListener for Recorder {
        fn send_event(&self, e: Event) {
            if let Event::Title(t) = e {
                self.0.lock().unwrap().push(t);
            }
        }
    }

    fn term<T: EventListener>(cols: usize, lines: usize, listener: T) -> Term<T> {
        let config = Config { scrolling_history: 100, default_cursor_style: UNSET_CURSOR, ..Config::default() };
        Term::new(config, &Size(cols, lines), listener)
    }

    fn feed<T: EventListener>(t: &mut Term<T>, bytes: &[u8]) {
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(t, bytes);
    }

    /// Every line from the top of the scrollback: text, attributes and wrap flags per cell.
    fn dump<T>(t: &Term<T>) -> Vec<String> {
        let g = t.grid();
        (-(g.history_size() as i32)..g.screen_lines() as i32)
            .map(|l| {
                (0..g.columns())
                    .map(|c| {
                        let cell = &g[Line(l)][Column(c)];
                        format!("{}{:?}{:?}{:?}{:?}", cell.c, cell.fg, cell.bg, cell.flags, cell.hyperlink())
                    })
                    .collect()
            })
            .collect()
    }

    /// The snapshot of `a`, fed to a fresh terminal, gives the same picture.
    fn same_after_snapshot(a: &mut Term<VoidListener>, titles: &Titles) -> (Term<Recorder>, Recorder) {
        let before = dump(a);
        let bytes = snapshot(a, titles);
        assert_eq!(dump(a), before, "the snapshot changed the terminal");
        let recorder = Recorder::default();
        let mut b = term(a.columns(), a.screen_lines(), recorder.clone());
        // Something else on screen first: the snapshot replaces it.
        feed(&mut b, b"old\r\nstuff\x1b[?1h");
        feed(&mut b, &bytes);
        assert_eq!(dump(&b), dump(a));
        assert_eq!(b.grid().cursor.point, a.grid().cursor.point);
        assert_eq!(b.mode(), a.mode());
        assert_eq!(b.cursor_style(), a.cursor_style());
        (b, recorder)
    }

    #[test]
    fn restores_screen_and_scrollback() {
        let mut a = term(10, 4, VoidListener);
        let mut text = Vec::new();
        for i in 0..12 {
            text.extend_from_slice(format!("rad {i}\r\n").as_bytes());
        }
        // Colours, attributes, a wrapped line, wide characters (one that does not fit at
        // the end of a line), a combining accent, a hyperlink and blank cells with colour.
        text.extend_from_slice(
            "\x1b[1;31mröd\x1b[0m \x1b[4:3;38;2;1;2;3;48;5;200mx\x1b[0m\r\n0123456789abc\r\n\
             12345678\u{4e16}\u{754c}e\u{301}\r\n\x1b]8;id=l;https://a.b\x1b\\länk\x1b]8;;\x1b\\ \x1b[44m\x1b[K\x1b[0m\r\n\
             \x1b[7mslut"
                .as_bytes(),
        );
        feed(&mut a, &text);
        assert!(a.grid().history_size() > 0);
        same_after_snapshot(&mut a, &Titles::default());
    }

    #[test]
    fn restores_modes_titles_and_alternate_screen() {
        let mut a = term(12, 5, VoidListener);
        feed(
            &mut a,
            b"prompt $ vim\r\n\x1b[?1049h\x1b[Hfullscreen\x1b[3;4Hhere\x1b[?1h\x1b=\x1b[?2004h\x1b[?1006h\x1b[?1002h",
        );
        feed(&mut a, b"\x1b[>1u\x1b[5 q\x1b[?25l\x1b]4;1;rgb:12/34/56\x07\x1b[32m");
        let titles = Titles { window: Some("vim a.txt".into()), tab: Some("värd".into()) };
        let (mut b, recorder) = same_after_snapshot(&mut a, &titles);
        assert_eq!(b.grid().cursor.template.fg, Color::Named(NamedColor::Green));
        assert_eq!(b.colors()[1], a.colors()[1]);
        assert_eq!(*recorder.0.lock().unwrap(), vec!["vim a.txt".to_string()]);
        let mut tabs = TitleScanner::default();
        assert_eq!(tabs.scan(&snapshot(&mut a, &titles)), vec!["värd"]);
        // Leaving the alternate screen shows the main screen of before.
        feed(&mut b, b"\x1b[?1049l");
        feed(&mut a, b"\x1b[?1049l");
        assert_eq!(dump(&b), dump(&a));
        assert_eq!(b.grid().cursor.point, a.grid().cursor.point);
        assert!(dump(&b)[0].starts_with('p'));
    }

    #[test]
    fn finds_osc30_titles() {
        let mut s = TitleScanner::default();
        assert_eq!(s.scan(b"ab\x1b]30;host\x07cd"), vec!["host"]);
        assert_eq!(s.scan(b"\x1b]30;\x1b\\"), vec![""]);
        assert!(s.scan(b"\x1b]2;window\x07\x1b]300;x\x07\x1b[31m").is_empty());
        // Split across reads, UTF-8 text, ST terminator.
        assert!(s.scan(b"\x1b]3").is_empty());
        assert!(s.scan(b"0;r\xc3\xa4").is_empty());
        assert_eq!(s.scan(b"ka\x1b\\"), vec!["r\u{e4}ka"]);
        // An ESC inside the text aborts and starts a new sequence.
        assert_eq!(s.scan(b"\x1b]30;a\x1b\x1b]30;b\x07"), vec!["b"]);
    }
}
