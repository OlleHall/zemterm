//! Terminal color schemes: the ones Konsole ships with, plus Konsole `.colorscheme` files
//! found in `~/.local/share/konsole`, `~/.local/share/zemterm` and `$XDG_DATA_DIRS`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::config::parse_color;
use crate::lang;

#[derive(Clone, Debug, PartialEq)]
pub struct ColorScheme {
    pub name: Cow<'static, str>,
    pub foreground: u32,
    pub background: u32,
    pub normal: [u32; 8],
    pub bright: [u32; 8],
}

impl ColorScheme {
    fn same_colors(&self, o: &ColorScheme) -> bool {
        (self.foreground, self.background, self.normal, self.bright) == (o.foreground, o.background, o.normal, o.bright)
    }
}

const fn scheme(
    name: &'static str,
    foreground: u32,
    background: u32,
    normal: [u32; 8],
    bright: [u32; 8],
) -> ColorScheme {
    ColorScheme { name: Cow::Borrowed(name), foreground, background, normal, bright }
}

/// Konsole's color schemes (data/color-schemes), plus Breeze on a black background.
/// The first one is the default.
pub const BUILTIN: &[ColorScheme] = &[
    scheme(
        "Breeze",
        0xfcfcfc,
        0x232627,
        [0x232627, 0xed1515, 0x11d116, 0xf67400, 0x1d99f3, 0x9b59b6, 0x1abc9c, 0xfcfcfc],
        [0x7f8c8d, 0xc0392b, 0x1cdc9a, 0xfdbc4b, 0x3daee9, 0x8e44ad, 0x16a085, 0xffffff],
    ),
    scheme(
        "Breeze, Black Background",
        0xfcfcfc,
        0x000000,
        [0x232627, 0xed1515, 0x11d116, 0xf67400, 0x1d99f3, 0x9b59b6, 0x1abc9c, 0xfcfcfc],
        [0x7f8c8d, 0xc0392b, 0x1cdc9a, 0xfdbc4b, 0x3daee9, 0x8e44ad, 0x16a085, 0xffffff],
    ),
    scheme(
        "Blue on Black",
        0x0077ff,
        0x000000,
        [0x000000, 0xfa0000, 0x18b218, 0xb26818, 0x7d9823, 0xe11ee1, 0x0086df, 0xffffff],
        [0x686868, 0x4b5dff, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x0044ff, 0x323232],
    ),
    scheme(
        "Campbell",
        0xcccccc,
        0x0c0c0c,
        [0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc],
        [0x7c7c7c, 0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2],
    ),
    scheme(
        "Green on Black",
        0x18f018,
        0x000000,
        [0x000000, 0xfa4b4b, 0x18b218, 0xb26818, 0x1818b2, 0xe11ee1, 0x18b2b2, 0xb2b2b2],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x54ffff, 0xffffff],
    ),
    scheme(
        "Linux Colors",
        0xb2b2b2,
        0x000000,
        [0x000000, 0xb21818, 0x18b218, 0xb26818, 0x1818b2, 0xb218b2, 0x18b2b2, 0xb2b2b2],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x54ffff, 0xffffff],
    ),
    scheme(
        "Dark Pastels",
        0xdcdccc,
        0x2c2c2c,
        [0x3f3f3f, 0x705050, 0x60b48a, 0xdfaf8f, 0x9ab8d7, 0xdc8cc3, 0x8cd0d3, 0xdcdccc],
        [0x709080, 0xdca3a3, 0x72d5a3, 0xf0dfaf, 0x94bff3, 0xec93d3, 0x93e0e3, 0xffffff],
    ),
    scheme(
        "Red on Black",
        0xff0000,
        0x000000,
        [0x000000, 0xfa8e08, 0x18b218, 0xb26818, 0x1e4798, 0xe11ee1, 0x0086df, 0xffffff],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0xff0004, 0x323232],
    ),
    scheme(
        "Solarized",
        0x839496,
        0x002b36,
        [0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5],
        [0x6a7779, 0xcb4b16, 0x859900, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3],
    ),
    scheme(
        "Solarized Light",
        0x657b83,
        0xfdf6e3,
        [0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5],
        [0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3],
    ),
    scheme(
        "Black on Light Yellow",
        0x000000,
        0xffffdd,
        [0x000000, 0xb21818, 0x18b218, 0xb26818, 0x1818b2, 0xb218b2, 0x18b2b2, 0xb2b2b2],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x54ffff, 0xffffff],
    ),
    scheme(
        "Black on White",
        0x000000,
        0xffffff,
        [0x000000, 0xb21818, 0x18b218, 0xb26818, 0x1818b2, 0xb218b2, 0x18b2b2, 0xb2b2b2],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x54ffff, 0xffffff],
    ),
    scheme(
        "White on Black",
        0xffffff,
        0x000000,
        [0x000000, 0xb21818, 0x18b218, 0xb26818, 0x1818b2, 0xb218b2, 0x18b2b2, 0xb2b2b2],
        [0x686868, 0xff5454, 0x54ff54, 0xffff54, 0x5454ff, 0xff54ff, 0x54ffff, 0xffffff],
    ),
];

/// The Swedish names of the built-in schemes.
const SWEDISH: &[(&str, &str)] = &[
    ("Breeze, Black Background", "Breeze, svart bakgrund"),
    ("Blue on Black", "Blått på svart"),
    ("Green on Black", "Grönt på svart"),
    ("Linux Colors", "Linux-färger"),
    ("Dark Pastels", "Mörka pasteller"),
    ("Red on Black", "Rött på svart"),
    ("Solarized Light", "Solarized, ljus"),
    ("Black on Light Yellow", "Svart på ljusgult"),
    ("Black on White", "Svart på vitt"),
    ("White on Black", "Vitt på svart"),
];

/// The built-in schemes followed by scheme files that add something new.
pub fn all() -> Vec<ColorScheme> {
    let mut schemes = BUILTIN.to_vec();
    if lang::swedish() {
        for s in &mut schemes {
            if let Some((_, sv)) = SWEDISH.iter().find(|(en, _)| *en == s.name) {
                s.name = Cow::Borrowed(sv);
            }
        }
    }
    for path in scheme_files() {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(s) = parse_konsole(&text, &stem)
            && !schemes.iter().any(|o| o.same_colors(&s))
        {
            schemes.push(s);
        }
    }
    schemes
}

fn scheme_files() -> Vec<PathBuf> {
    let env_dir = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    let mut dirs: Vec<PathBuf> = env_dir("XDG_DATA_HOME")
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .into_iter()
        .collect();
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty());
    dirs.extend(
        data_dirs
            .as_deref()
            .unwrap_or("/usr/local/share:/usr/share")
            .split(':')
            .map(PathBuf::from)
            .filter(|p| p.is_absolute()),
    );
    let mut files = Vec::new();
    for dir in dirs {
        for app in ["zemterm", "konsole"] {
            let Ok(entries) = std::fs::read_dir(dir.join(app)) else { continue };
            let mut found: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "colorscheme"))
                .collect();
            found.sort();
            files.extend(found);
        }
    }
    files
}

/// Parse a Konsole `.colorscheme` file (INI with `[Foreground]`, `[Color0]` ...
/// `[Color7Intense]` sections holding `Color=r,g,b`).
pub fn parse_konsole(text: &str, fallback_name: &str) -> Option<ColorScheme> {
    let mut section = "";
    let mut colors = HashMap::new();
    let mut name = None;
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match (section, key.trim()) {
            ("General", "Description") => name = Some(value.trim().to_string()).filter(|n| !n.is_empty()),
            (_, "Color") => {
                if let Some(c) = parse_rgb(value) {
                    colors.insert(section, c);
                }
            },
            _ => {},
        }
    }
    let get = |s: &str| colors.get(s).copied();
    let mut normal = [0; 8];
    let mut bright = [0; 8];
    for i in 0..8 {
        normal[i] = get(&format!("Color{i}"))?;
        bright[i] = get(&format!("Color{i}Intense")).unwrap_or(normal[i]);
    }
    Some(ColorScheme {
        name: Cow::Owned(name.unwrap_or_else(|| fallback_name.to_string())),
        foreground: get("Foreground")?,
        background: get("Background")?,
        normal,
        bright,
    })
}

/// `r,g,b` as Konsole writes it, or `#rrggbb`.
fn parse_rgb(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.starts_with('#') {
        return parse_color(s);
    }
    let mut parts = s.split(',').map(|p| p.trim().parse::<u8>().ok());
    let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
    Some((r as u32) << 16 | (g as u32) << 8 | b as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_konsole_files() {
        let text = "[Background]\nColor=0,0,0\n\n[Foreground]\nColor=255,255,255\n\n[General]\nDescription=Test\n";
        let mut body = String::from(text);
        for i in 0..8 {
            body += &format!("[Color{i}]\nColor={i},0,0\n[Color{i}Intense]\nColor=#0000{i:02x}\n");
        }
        let s = parse_konsole(&body, "file").unwrap();
        assert_eq!(s.name, "Test");
        assert_eq!((s.foreground, s.background), (0xffffff, 0));
        assert_eq!(s.normal[3], 0x030000);
        assert_eq!(s.bright[7], 0x000007);
        // Missing palette colors make the file unusable.
        assert!(parse_konsole(text, "file").is_none());
    }
}
