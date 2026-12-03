//! Colors of the tab bar, menus and dialogs: built-in Breeze light/dark, or the desktop's
//! own color scheme (KDE `kdeglobals`, GTK settings) when following the system.

use std::path::PathBuf;
use std::time::SystemTime;

use crate::canvas::mix;
use crate::config::UiTheme;

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub bar_bg: u32,
    pub tab_bg: u32,
    pub tab_hover_bg: u32,
    /// Background of the active tab. `None` merges it with the terminal background.
    pub tab_active_bg: Option<u32>,
    pub text: u32,
    pub text_dim: u32,
    pub text_disabled: u32,
    pub accent: u32,
    pub menu_bg: u32,
    pub menu_border: u32,
    pub hover_bg: u32,
    pub separator: u32,
    pub field_bg: u32,
    pub field_border: u32,
    pub button_bg: u32,
    pub button_primary_bg: u32,
    pub scrollbar_thumb: u32,
    pub scrollbar_thumb_active: u32,
}

/// The handful of base colors a theme is derived from (named after the KDE color groups).
struct Scheme {
    window_bg: u32,
    window_fg: u32,
    window_fg_inactive: u32,
    view_bg: u32,
    button_bg: u32,
    accent: u32,
}

const BREEZE_LIGHT: Scheme = Scheme {
    window_bg: 0xeff0f1,
    window_fg: 0x232629,
    window_fg_inactive: 0x707d8a,
    view_bg: 0xffffff,
    button_bg: 0xfcfcfc,
    accent: 0x3daee9,
};

impl Theme {
    pub fn dark() -> Theme {
        Theme {
            dark: true,
            bar_bg: 0x1b1e20,
            tab_bg: 0x313438,
            tab_hover_bg: 0x3c3f43,
            tab_active_bg: None,
            text: 0xfcfcfc,
            text_dim: 0xa1a9b1,
            text_disabled: 0x6e7175,
            accent: 0x3daee9,
            menu_bg: 0x2a2e32,
            menu_border: 0x484d52,
            hover_bg: 0x2b5b78,
            separator: 0x40454a,
            field_bg: 0x1d2023,
            field_border: 0x50555a,
            button_bg: 0x363b40,
            button_primary_bg: 0x2b5b78,
            scrollbar_thumb: 0x5a5f64,
            scrollbar_thumb_active: 0x3daee9,
        }
    }

    pub fn light() -> Theme {
        Theme::from_scheme(&BREEZE_LIGHT)
    }

    /// Resolve the configured mode into concrete colors.
    pub fn resolve(mode: UiTheme) -> Theme {
        match mode {
            UiTheme::Light => Theme::light(),
            UiTheme::Dark => Theme::dark(),
            UiTheme::System => system_theme(),
        }
    }

    fn from_scheme(s: &Scheme) -> Theme {
        let (bg, fg) = (s.window_bg, s.window_fg);
        let dark = luma(bg) < 128;
        // `shade(t)`: the window background moved `t`/255 of the way towards the text color.
        let shade = |t: u32| mix(bg, fg, t);
        if dark {
            Theme {
                dark,
                bar_bg: mix(bg, 0x000000, 45),
                tab_bg: shade(20),
                tab_hover_bg: shade(32),
                tab_active_bg: None,
                text: fg,
                text_dim: s.window_fg_inactive,
                text_disabled: shade(100),
                accent: s.accent,
                menu_bg: bg,
                menu_border: shade(48),
                hover_bg: mix(bg, s.accent, 90),
                separator: shade(30),
                field_bg: s.view_bg,
                field_border: mix(s.view_bg, fg, 64),
                button_bg: s.button_bg,
                button_primary_bg: mix(s.button_bg, s.accent, 90),
                scrollbar_thumb: shade(90),
                scrollbar_thumb_active: s.accent,
            }
        } else {
            Theme {
                dark,
                bar_bg: shade(46),
                tab_bg: shade(30),
                tab_hover_bg: shade(14),
                tab_active_bg: Some(bg),
                text: fg,
                text_dim: s.window_fg_inactive,
                text_disabled: shade(100),
                accent: s.accent,
                menu_bg: bg,
                menu_border: shade(60),
                hover_bg: mix(bg, s.accent, 70),
                separator: shade(36),
                field_bg: s.view_bg,
                field_border: mix(s.view_bg, fg, 72),
                button_bg: s.button_bg,
                button_primary_bg: mix(s.button_bg, s.accent, 60),
                scrollbar_thumb: shade(90),
                scrollbar_thumb_active: s.accent,
            }
        }
    }
}

impl Default for Theme {
    fn default() -> Theme {
        Theme::dark()
    }
}

fn luma(c: u32) -> u32 {
    let (r, g, b) = ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
    (r * 299 + g * 587 + b * 114) / 1000
}

// ---------------------------------------------------------------------------------------------
// Desktop detection

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// Configuration files consulted when following the system, most important first.
fn kdeglobals_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = config_home().into_iter().map(|d| d.join("kdeglobals")).collect();
    let dirs = std::env::var("XDG_CONFIG_DIRS").ok().filter(|d| !d.is_empty());
    for dir in dirs.as_deref().unwrap_or("/etc/xdg").split(':').filter(|d| !d.is_empty()) {
        paths.push(PathBuf::from(dir).join("kdeglobals"));
    }
    paths
}

fn gtk_settings_paths() -> Vec<PathBuf> {
    config_home()
        .map(|d| vec![d.join("gtk-4.0/settings.ini"), d.join("gtk-3.0/settings.ini")])
        .unwrap_or_default()
}

fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_uppercase()
}

/// Modification times of the files the system theme is read from. When this changes the
/// theme is re-read.
pub fn system_stamp() -> Vec<Option<SystemTime>> {
    kdeglobals_paths()
        .iter()
        .chain(gtk_settings_paths().iter())
        .map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .collect()
}

fn system_theme() -> Theme {
    let desktop = desktop();
    let kde_ok = desktop.is_empty() || desktop.contains("KDE");
    if kde_ok {
        if let Some(theme) = kde_theme() {
            return theme;
        }
    }
    if let Some(dark) = gtk_prefers_dark(&desktop) {
        return if dark { Theme::dark() } else { Theme::light() };
    }
    // KDE without a color scheme in kdeglobals uses Breeze light, as do most desktops.
    Theme::light()
}

/// Minimal INI reader: the value of `key` in section `[section]`.
fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_section = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == format!("[{section}]");
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return Some(v.trim());
            }
        }
    }
    None
}

fn parse_rgb(v: &str) -> Option<u32> {
    let mut parts = v.split(',').map(|p| p.trim().parse::<u8>().ok());
    let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
    Some(((r as u32) << 16) | ((g as u32) << 8) | b as u32)
}

fn kde_theme() -> Option<Theme> {
    let texts: Vec<String> = kdeglobals_paths().iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect();
    // The user's file overrides the system-wide ones key by key.
    let color = |section: &str, key: &str| {
        texts.iter().find_map(|t| ini_value(t, section, key).and_then(parse_rgb))
    };
    let window_bg = color("Colors:Window", "BackgroundNormal")?;
    let window_fg = color("Colors:Window", "ForegroundNormal").unwrap_or(if luma(window_bg) < 128 {
        0xfcfcfc
    } else {
        0x232629
    });
    let scheme = Scheme {
        window_bg,
        window_fg,
        window_fg_inactive: color("Colors:Window", "ForegroundInactive").unwrap_or(mix(window_bg, window_fg, 150)),
        view_bg: color("Colors:View", "BackgroundNormal").unwrap_or(window_bg),
        button_bg: color("Colors:Button", "BackgroundNormal").unwrap_or(window_bg),
        accent: color("Colors:Selection", "BackgroundNormal")
            .or_else(|| color("General", "AccentColor"))
            .unwrap_or(0x3daee9),
    };
    Some(Theme::from_scheme(&scheme))
}

/// Whether a GTK-based desktop asks for a dark theme; `None` when it does not say.
fn gtk_prefers_dark(desktop: &str) -> Option<bool> {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        if !theme.is_empty() {
            return Some(theme.to_ascii_lowercase().contains("dark"));
        }
    }
    if desktop.contains("GNOME") || desktop.contains("UNITY") || desktop.contains("CINNAMON") {
        if let Ok(out) = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .stderr(std::process::Stdio::null())
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if s.contains("prefer-dark") {
                return Some(true);
            }
            if s.contains("prefer-light") {
                return Some(false);
            }
        }
    }
    for path in gtk_settings_paths() {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if let Some(v) = ini_value(&text, "Settings", "gtk-application-prefer-dark-theme") {
            if v == "1" || v.eq_ignore_ascii_case("true") {
                return Some(true);
            }
        }
        if let Some(name) = ini_value(&text, "Settings", "gtk-theme-name") {
            return Some(name.to_ascii_lowercase().contains("dark"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ini_sections() {
        let text = "[Colors:Header]\nBackgroundNormal=1,2,3\n[Colors:Header][Inactive]\nBackgroundNormal=4,5,6\n\
                    [Colors:Window]\nBackgroundNormal = 239,240,241\n";
        assert_eq!(ini_value(text, "Colors:Window", "BackgroundNormal").and_then(parse_rgb), Some(0xeff0f1));
        assert_eq!(ini_value(text, "Colors:Header", "BackgroundNormal").and_then(parse_rgb), Some(0x010203));
        assert_eq!(ini_value(text, "Colors:View", "BackgroundNormal"), None);
        assert_eq!(parse_rgb("1,2"), None);
    }

    #[test]
    fn scheme_brightness() {
        assert!(!Theme::light().dark);
        assert!(Theme::light().tab_active_bg.is_some());
        let dark = Theme::from_scheme(&Scheme {
            window_bg: 0x202326,
            window_fg: 0xfcfcfc,
            window_fg_inactive: 0xa1a9b1,
            view_bg: 0x141618,
            button_bg: 0x292c30,
            accent: 0x3daee9,
        });
        assert!(dark.dark && dark.tab_active_bg.is_none());
    }
}
