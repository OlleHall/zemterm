//! Translation of keyboard and mouse input into xterm escape sequences.

use alacritty_terminal::term::TermMode;
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::actions::physical_char;

/// Bytes (as text, transcoded by the session) to send for a key press.
pub fn key_to_text(ev: &KeyEvent, mods: ModifiersState, mode: TermMode) -> Option<String> {
    let shift = mods.shift_key();
    let alt = mods.alt_key();
    let ctrl = mods.control_key();
    let modnum = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let esc = |s: &str| if alt { format!("\x1b{s}") } else { s.to_string() };

    let cursor = |c: char| {
        if modnum > 1 {
            format!("\x1b[1;{modnum}{c}")
        } else if app_cursor {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| if modnum > 1 { format!("\x1b[{n};{modnum}~") } else { format!("\x1b[{n}~") };
    let ss3 = |c: char| if modnum > 1 { format!("\x1b[1;{modnum}{c}") } else { format!("\x1bO{c}") };

    match &ev.logical_key {
        Key::Named(named) => {
            let s = match named {
                NamedKey::ArrowUp => cursor('A'),
                NamedKey::ArrowDown => cursor('B'),
                NamedKey::ArrowRight => cursor('C'),
                NamedKey::ArrowLeft => cursor('D'),
                NamedKey::Home => cursor('H'),
                NamedKey::End => cursor('F'),
                NamedKey::Insert => tilde(2),
                NamedKey::Delete => tilde(3),
                NamedKey::PageUp => tilde(5),
                NamedKey::PageDown => tilde(6),
                NamedKey::F1 => ss3('P'),
                NamedKey::F2 => ss3('Q'),
                NamedKey::F3 => ss3('R'),
                NamedKey::F4 => ss3('S'),
                NamedKey::F5 => tilde(15),
                NamedKey::F6 => tilde(17),
                NamedKey::F7 => tilde(18),
                NamedKey::F8 => tilde(19),
                NamedKey::F9 => tilde(20),
                NamedKey::F10 => tilde(21),
                NamedKey::F11 => tilde(23),
                NamedKey::F12 => tilde(24),
                NamedKey::Enter => {
                    if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
                        esc("\r\n")
                    } else {
                        esc("\r")
                    }
                },
                NamedKey::Backspace => {
                    if ctrl {
                        esc("\x08")
                    } else {
                        esc("\x7f")
                    }
                },
                NamedKey::Tab => {
                    if shift {
                        "\x1b[Z".into()
                    } else {
                        esc("\t")
                    }
                },
                NamedKey::Escape => esc("\x1b"),
                NamedKey::Space => {
                    if ctrl {
                        esc("\0")
                    } else {
                        esc(" ")
                    }
                },
                _ => return ev.text.as_ref().map(|t| t.to_string()).filter(|t| !t.is_empty()),
            };
            Some(s)
        },
        Key::Character(chars) => {
            if ctrl {
                let mut c = chars.chars().next()?;
                if !c.is_ascii() {
                    if let Some(p) = physical_char(ev.physical_key) {
                        c = p;
                    }
                }
                if let Some(code) = ctrl_code(c) {
                    return Some(esc(&(code as char).to_string()));
                }
            }
            let text = ev.text.as_deref().unwrap_or(chars.as_str());
            if text.is_empty() {
                return None;
            }
            Some(esc(text))
        },
        Key::Dead(_) => None,
        _ => ev.text.as_ref().map(|t| t.to_string()).filter(|t| !t.is_empty()),
    }
}

fn ctrl_code(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '~' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    Press,
    Release,
    Motion,
}

/// Encode a mouse event report. `button`: 0 left, 1 middle, 2 right, 3 none,
/// 64/65 wheel up/down. `col`/`row` are 0-based.
pub fn mouse_report(
    mode: TermMode,
    button: u8,
    kind: MouseKind,
    col: usize,
    row: usize,
    mods: ModifiersState,
) -> Option<Vec<u8>> {
    let mut code = button as u32;
    if mods.shift_key() {
        code += 4;
    }
    if mods.alt_key() {
        code += 8;
    }
    if mods.control_key() {
        code += 16;
    }
    if kind == MouseKind::Motion {
        code += 32;
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if kind == MouseKind::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    if kind == MouseKind::Release {
        // Legacy encodings cannot tell which button was released.
        code = (code & !3) | 3;
    }
    let mut out = b"\x1b[M".to_vec();
    if mode.contains(TermMode::UTF8_MOUSE) {
        for v in [32 + code, 32 + x, 32 + y] {
            let c = char::from_u32(v)?;
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    } else {
        if x > 223 || y > 223 {
            return None;
        }
        out.extend([(32 + code) as u8, (32 + x) as u8, (32 + y) as u8]);
    }
    Some(out)
}
