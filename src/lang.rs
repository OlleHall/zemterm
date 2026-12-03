//! The language of the user interface: English (the default) or Swedish.
//!
//! Texts are written in both languages where they are used: `tr!("Close Tab", "Stäng flik")`
//! gives one of them, and `trf!` formats them like `format!`. Shared with zemterm-agent, which
//! gets the language from zemterm.

use std::sync::atomic::{AtomicBool, Ordering};

static SWEDISH: AtomicBool = AtomicBool::new(false);

pub fn swedish() -> bool {
    SWEDISH.load(Ordering::Relaxed)
}

pub fn set_swedish(on: bool) {
    SWEDISH.store(on, Ordering::Relaxed);
}

/// The language as a code, `en` or `sv`.
pub fn code() -> &'static str {
    if swedish() { "sv" } else { "en" }
}

/// Use the language with this code; anything but Swedish is English.
pub fn set_code(code: &str) {
    set_swedish(code.trim().starts_with("sv"));
}

/// "1 tab", "3 tabs".
pub fn tabs(n: usize) -> String {
    match (swedish(), n) {
        (false, 1) => "1 tab".into(),
        (false, n) => format!("{n} tabs"),
        (true, 1) => "1 flik".into(),
        (true, n) => format!("{n} flikar"),
    }
}

/// For `tr!`: a text without `{}`, which `trf!` would format.
pub const fn plain(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' || b[i] == b'}' {
            return false;
        }
        i += 1;
    }
    true
}

/// The English or the Swedish text, a `&'static str`.
macro_rules! tr {
    ($en:literal, $sv:literal $(,)?) => {{
        const _: () = assert!($crate::lang::plain($en) && $crate::lang::plain($sv), "tr! does not format, use trf!");
        if $crate::lang::swedish() { $sv } else { $en }
    }};
}

/// `format!` with the English or the Swedish text.
macro_rules! trf {
    ($en:literal, $sv:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::swedish() { format!($sv $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

pub(crate) use {tr, trf};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_language() {
        let n = 2;
        set_swedish(false);
        assert_eq!((tr!("Tab", "Flik"), trf!("{n} x", "{n} y"), tabs(1)), ("Tab", "2 x".into(), "1 tab".into()));
        set_swedish(true);
        assert_eq!((tr!("Tab", "Flik"), trf!("{} x", "{} y", n), tabs(3)), ("Flik", "2 y".into(), "3 flikar".into()));
        set_code("en");
        assert!(!swedish());
    }
}
