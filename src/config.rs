//! Configuration file handling (`~/.config/zemterm/zemterm.toml`).

use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::lang::{tr, trf};
use crate::schemes::{self, ColorScheme};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TabBarMode {
    #[default]
    Always,
    Auto,
    Never,
}

impl TabBarMode {
    pub const ALL: [TabBarMode; 3] = [TabBarMode::Always, TabBarMode::Auto, TabBarMode::Never];

    pub fn label(self) -> &'static str {
        match self {
            TabBarMode::Always => tr!("Always shown", "Visas alltid"),
            TabBarMode::Auto => tr!("Shown when needed", "Visas vid behov"),
            TabBarMode::Never => tr!("Never shown", "Visas aldrig"),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TabBarPosition {
    #[default]
    Top,
    Bottom,
}

impl TabBarPosition {
    pub const ALL: [TabBarPosition; 2] = [TabBarPosition::Top, TabBarPosition::Bottom];

    pub fn label(self) -> &'static str {
        match self {
            TabBarPosition::Top => tr!("At the top", "Överst"),
            TabBarPosition::Bottom => tr!("At the bottom", "Nederst"),
        }
    }
}

/// Colors of the tab bar, menus and dialogs.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum UiTheme {
    /// Follow the desktop's color scheme (KDE or GTK settings).
    #[default]
    System,
    Light,
    Dark,
}

impl UiTheme {
    pub const ALL: [UiTheme; 3] = [UiTheme::System, UiTheme::Light, UiTheme::Dark];

    pub fn label(self) -> &'static str {
        match self {
            UiTheme::System => tr!("Follow the system", "Följ systemet"),
            UiTheme::Light => tr!("Light", "Ljust"),
            UiTheme::Dark => tr!("Dark", "Mörkt"),
        }
    }
}

/// The language of menus, dialogs and messages.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "sv")]
    Swedish,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::Swedish];

    /// The name of the language in itself.
    pub fn label(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Swedish => "Svenska",
        }
    }

    /// Make it the language of everything shown.
    pub fn apply(self) {
        crate::lang::set_swedish(self == Language::Swedish);
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CursorShapeCfg {
    #[default]
    Block,
    Underline,
    Beam,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ColorConfig {
    pub foreground: String,
    pub background: String,
    /// Empty means "use the foreground color".
    pub cursor: String,
    pub selection_background: String,
    /// Empty means "keep the text color".
    pub selection_foreground: String,
    /// Tab background while the tab runs something as root.
    pub root_tab: String,
    /// Tab bar background while voice mode is on.
    pub voice_bar: String,
    pub normal: [String; 8],
    pub bright: [String; 8],
}

impl Default for ColorConfig {
    fn default() -> Self {
        let mut colors = Self {
            foreground: String::new(),
            background: String::new(),
            cursor: String::new(),
            selection_background: "#2f6fa3".into(),
            selection_foreground: "#ffffff".into(),
            root_tab: "#c0392b".into(),
            voice_bar: "#1f7a4d".into(),
            normal: Default::default(),
            bright: Default::default(),
        };
        colors.set_scheme(&schemes::BUILTIN[0]);
        colors
    }
}

impl ColorConfig {
    /// Take the terminal colors from a scheme. Selection and root tab colors are kept.
    pub fn set_scheme(&mut self, s: &ColorScheme) {
        let hex = |c: u32| format!("#{c:06x}");
        self.foreground = hex(s.foreground);
        self.background = hex(s.background);
        self.cursor.clear();
        self.normal = s.normal.map(hex);
        self.bright = s.bright.map(hex);
    }

    /// The scheme these colors come from, if they were not edited by hand.
    pub fn scheme<'a>(&self, schemes: &'a [ColorScheme]) -> Option<&'a ColorScheme> {
        let same = |a: &str, b: u32| parse_color(a) == Some(b);
        let same_all = |a: &[String; 8], b: &[u32; 8]| a.iter().zip(b).all(|(a, b)| same(a, *b));
        schemes.iter().find(|s| {
            same(&self.foreground, s.foreground)
                && same(&self.background, s.background)
                && same_all(&self.normal, &s.normal)
                && same_all(&self.bright, &s.bright)
        })
    }
}

/// A host in the "New Remote Tab" menus.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct RemoteHost {
    /// Menu label. Empty means the destination.
    pub name: String,
    /// ssh destination, e.g. `root@janeway`.
    pub host: String,
    /// Extra ssh options separated by spaces, e.g. `-p 2222`.
    pub ssh_args: String,
}

impl RemoteHost {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { self.host.trim() } else { self.name.trim() }
    }
}

/// A tab of a tab group.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct GroupTab {
    /// Tab title. Empty means the automatic one.
    pub name: String,
    /// Typed into the tab's shell once it is up, so that the shell remains when it ends.
    pub command: String,
    /// Working directory; `~` is the home directory. Empty means home.
    pub dir: String,
}

/// Tabs opened together (Open Tab Group), e.g. ssh sessions that are always wanted.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TabGroup {
    pub name: String,
    #[serde(rename = "tab")]
    pub tabs: Vec<GroupTab>,
}

/// Voice mode (Settings → Speech to Text).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceConfig {
    /// Whisper server: a WAV file is posted as `file`, the answer is JSON with `text`.
    pub whisper_url: String,
    /// OpenAI-compatible chat completions URL of the LLM that corrects the text.
    /// Empty = paste Whisper's text as it is.
    pub llm_url: String,
    pub llm_model: String,
    /// Record on another machine over ssh, e.g. the desktop when zemterm is shown over
    /// X forwarding. Empty = this machine.
    pub ssh_host: String,
    /// ALSA device for `arecord`.
    pub audio_device: String,
    /// How loud (RMS of the 16 bit samples) a sound must be to count as speech.
    pub threshold: u32,
    /// Press Enter after the text.
    pub auto_enter: bool,
    /// Shortcut that turns voice mode on and off. Empty = none.
    pub shortcut: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            whisper_url: String::new(),
            llm_url: String::new(),
            llm_model: String::new(),
            ssh_host: String::new(),
            audio_device: "default".into(),
            threshold: 500,
            auto_enter: false,
            shortcut: "Ctrl+Shift+M".into(),
        }
    }
}

pub const MIN_THRESHOLD: u32 = 50;
pub const MAX_THRESHOLD: u32 = 20_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct KeyBindingCfg {
    pub keys: String,
    pub action: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Font family. Empty means the system monospace font.
    pub font_family: String,
    /// Font size in points.
    pub font_size: f32,
    /// Default character encoding for new tabs.
    pub encoding: String,
    /// Shell command. Empty means `$SHELL`.
    pub shell: String,
    pub scrollback_lines: usize,
    pub tab_bar: TabBarMode,
    /// Tab bar at the top or bottom of the window.
    pub tab_bar_position: TabBarPosition,
    /// Light or dark tab bar, menus and dialogs ("system", "light" or "dark").
    pub ui_theme: UiTheme,
    /// The language of menus and dialogs ("en" or "sv").
    pub language: Language,
    pub show_scrollbar: bool,
    /// Draw the tab red while its foreground program runs as root (su, sudo ...).
    pub highlight_root: bool,
    pub cursor_shape: CursorShapeCfg,
    /// Draw bold text in the bright color variants.
    pub bold_is_bright: bool,
    /// Initial window size in character cells.
    pub columns: u16,
    pub lines: u16,
    pub colors: ColorConfig,
    /// Extra/overriding key bindings. Use action = "none" to remove a default binding.
    pub keybindings: Vec<KeyBindingCfg>,
    /// Hosts for remote tabs (Settings → Remote Connections).
    #[serde(rename = "remote")]
    pub remotes: Vec<RemoteHost>,
    /// Voice mode settings.
    pub voice: VoiceConfig,
    /// Tab groups (Open Tab Group).
    #[serde(rename = "group")]
    pub groups: Vec<TabGroup>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            font_size: 11.0,
            encoding: "UTF-8".into(),
            shell: String::new(),
            scrollback_lines: 10_000,
            tab_bar: TabBarMode::Always,
            tab_bar_position: TabBarPosition::Top,
            ui_theme: UiTheme::System,
            language: Language::English,
            show_scrollbar: true,
            highlight_root: true,
            cursor_shape: CursorShapeCfg::Block,
            bold_is_bright: true,
            columns: 100,
            lines: 30,
            colors: ColorConfig::default(),
            keybindings: Vec::new(),
            remotes: Vec::new(),
            voice: VoiceConfig::default(),
            groups: Vec::new(),
        }
    }
}

/// The comment at the top of the configuration file.
fn header() -> &'static str {
    tr!(
        "\
# zemterm configuration.
# Font, size, encoding and more can also be changed under Settings in the context menu.
#
# Add your own shortcuts like this (action = \"none\" removes a default binding):
#
# [[keybindings]]
# keys = \"Ctrl+Shift+T\"
# action = \"new_tab\"
#
# Actions: new_tab, new_window, close_tab, close_window, next_tab, prev_tab,
# move_tab_left, move_tab_right, goto_tab_1 .. goto_tab_9, detach_tab, rename_tab,
# copy, paste, paste_selection, select_all, font_bigger, font_smaller, font_reset,
# font_size_dialog, font_picker, save_font_default, scroll_line_up, scroll_line_down,
# scroll_page_up, scroll_page_down, scroll_top, scroll_bottom, clear_scrollback,
# clear_and_reset, toggle_tab_position, settings, fullscreen, show_menu, toggle_voice,
# voice_settings, tab_groups, save_tab_group, save_start_profile, none

",
        "\
# zemterm konfiguration.
# Teckensnitt, storlek, kodning m.m. kan även ändras via Inställningar i högerklicksmenyn.
#
# Egna kortkommandon läggs till så här (action = \"none\" tar bort en standardbindning):
#
# [[keybindings]]
# keys = \"Ctrl+Shift+T\"
# action = \"new_tab\"
#
# Tillgängliga actions: new_tab, new_window, close_tab, close_window, next_tab, prev_tab,
# move_tab_left, move_tab_right, goto_tab_1 .. goto_tab_9, detach_tab, rename_tab,
# copy, paste, paste_selection, select_all, font_bigger, font_smaller, font_reset,
# font_size_dialog, font_picker, save_font_default, scroll_line_up, scroll_line_down,
# scroll_page_up, scroll_page_down, scroll_top, scroll_bottom, clear_scrollback,
# clear_and_reset, toggle_tab_position, settings, fullscreen, show_menu, toggle_voice,
# voice_settings, tab_groups, save_tab_group, save_start_profile, none

"
    )
}

impl Config {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("zemterm").join("zemterm.toml")
    }

    /// Directory of the host profiles used by `zemterm --connect`.
    pub fn hosts_dir() -> PathBuf {
        Self::path().with_file_name("hosts")
    }

    /// The profile file of a `--connect` host.
    pub fn profile_path(name: &str) -> PathBuf {
        let mut file: String =
            name.chars().map(|c| if c.is_alphanumeric() || "._-@".contains(c) { c } else { '_' }).collect();
        if file.is_empty() || file.starts_with('.') {
            file.insert(0, '_');
        }
        Self::hosts_dir().join(format!("{file}.toml"))
    }

    /// Load the configuration. Returns the defaults (plus an error message) on failure.
    pub fn load() -> (Config, Option<String>) {
        Self::load_profile(None)
    }

    /// Load the configuration with the profile of a `--connect` host on top of it: the
    /// profile holds only what differs.
    pub fn load_profile(profile: Option<&str>) -> (Config, Option<String>) {
        let mut table = match read_table(&Self::path()) {
            Ok(t) => t.unwrap_or_default(),
            Err(err) => return (Config::default(), Some(err)),
        };
        let mut error = None;
        if let Some(name) = profile {
            let over = match read_table(&Self::profile_path(name)) {
                Ok(t) => t.unwrap_or_default(),
                Err(err) => {
                    error = Some(err);
                    toml::Table::new()
                },
            };
            table = with_profile(table, &over);
        }
        match toml::Value::Table(table).try_into::<Config>() {
            Ok(mut cfg) => {
                cfg.sanitize();
                (cfg, error)
            },
            Err(err) => (Config::default(), Some(format!("{}: {err}", Self::path().display()))),
        }
    }

    /// Serialize read-modify-rename across local and --connect processes. The directory
    /// stays put when the files are replaced, so every writer locks the same inode.
    pub fn save_changes(&self, previous: &Config, host: Option<&str>) -> io::Result<()> {
        let path = Self::path();
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let lock = fs::File::open(dir)?;
        // SAFETY: lock owns this descriptor until the end of the function.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut edits = diff(&to_table(self)?, &to_table(previous)?);
        let mut base = read_table(&path).map_err(io::Error::other)?.unwrap_or_default();
        let old = host
            .map(|name| read_table(&Self::profile_path(name)))
            .transpose()
            .map_err(io::Error::other)?
            .flatten()
            .unwrap_or_default();
        let global = if host.is_some() { split_global_edits(&mut edits, &old) } else { std::mem::take(&mut edits) };
        // Include defaults on first save, keep hand-written values and unknown keys.
        if !global.is_empty() || (host.is_none() && !path.exists()) {
            let mut merged = to_table(&Config::default())?;
            merge(&mut merged, &base);
            merge(&mut merged, &global);
            let _: Config = toml::Value::Table(merged.clone()).try_into().map_err(io::Error::other)?;
            let body = toml::to_string_pretty(&merged).map_err(io::Error::other)?;
            let tmp = path.with_extension("toml.tmp");
            fs::write(&tmp, format!("{}{body}", header()))?;
            fs::rename(tmp, &path)?;
            base = merged;
        }
        let Some(name) = host else { return Ok(()) };
        if edits.is_empty() {
            return Ok(());
        }
        let profile = apply_profile_edits(base, old, &edits)?;
        let path = Self::profile_path(name);
        if profile.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        fs::create_dir_all(Self::hosts_dir())?;
        let body = toml::to_string_pretty(&profile).map_err(io::Error::other)?;
        let main = Self::path();
        let main = main.display();
        let header = trf!(
            "# zemterm: the profile of {name} (zemterm --connect={name}).\n\
             # Only what differs from {main} is here; the rest follows it.\n\
             # The tab groups ([[group]]) are the host's own and are not inherited.\n\n",
            "# zemterm: profil för {name} (zemterm --connect={name}).\n\
             # Bara det som skiljer sig från {main} står här; resten följer den.\n\
             # Flikgrupperna ([[group]]) är värdens egna och ärvs inte.\n\n"
        );
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("{header}{body}"))?;
        fs::rename(tmp, path)
    }

    fn sanitize(&mut self) {
        if !(self.font_size.is_finite() && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&self.font_size)) {
            self.font_size = Config::default().font_size;
        }
        if !crate::encoding::is_known(&self.encoding) {
            self.encoding = "UTF-8".into();
        }
        self.columns = self.columns.clamp(10, 1000);
        self.lines = self.lines.clamp(3, 500);
        self.scrollback_lines = self.scrollback_lines.min(1_000_000);
        self.voice.threshold = self.voice.threshold.clamp(MIN_THRESHOLD, MAX_THRESHOLD);
    }
}

/// Settings that are the same in every window, also those of a `--connect` host.
const GLOBAL_KEYS: &[&str] = &["remote", "voice", "keybindings", "language"];

/// Settings that each place has for itself: the local windows theirs and every `--connect` host
/// its own. A profile never inherits them from the main file.
const HOST_KEYS: &[&str] = &["group"];

/// Settings explicitly overridden in a profile are still edited there.
fn split_global_edits(edits: &mut toml::Table, profile: &toml::Table) -> toml::Table {
    let mut global = toml::Table::new();
    for &key in GLOBAL_KEYS {
        if !profile.contains_key(key)
            && let Some(value) = edits.remove(key)
        {
            global.insert(key.to_string(), value);
        }
    }
    global
}

fn apply_profile_edits(base: toml::Table, mut profile: toml::Table, edits: &toml::Table) -> io::Result<toml::Table> {
    let mut defaults = to_table(&Config::default())?;
    merge(&mut defaults, &base);
    merge(&mut profile, edits);
    let current = with_profile(defaults.clone(), &profile);
    let _: Config = toml::Value::Table(current.clone()).try_into().map_err(io::Error::other)?;
    Ok(profile_table(&current, &defaults, &profile))
}

/// The configuration of a `--connect` host: the main one with the host's profile on top.
fn with_profile(mut base: toml::Table, profile: &toml::Table) -> toml::Table {
    for key in HOST_KEYS {
        base.remove(*key);
    }
    merge(&mut base, profile);
    base
}

/// The profile of a host whose configuration is `mine`: what differs from `base`, the settings
/// that are otherwise the same everywhere if the profile (`old`, as it was) sets them by hand,
/// and the host's own settings unless they are empty.
fn profile_table(mine: &toml::Table, base: &toml::Table, old: &toml::Table) -> toml::Table {
    let mut profile = diff(mine, base);
    for key in GLOBAL_KEYS {
        profile.remove(*key);
        if let Some(v) = old.get(*key) {
            profile.insert(key.to_string(), v.clone());
        }
    }
    for key in HOST_KEYS {
        profile.remove(*key);
        if let Some(v) = mine.get(*key).filter(|v| v.as_array().is_none_or(|a| !a.is_empty())) {
            profile.insert(key.to_string(), v.clone());
        }
    }
    profile
}

/// `Ok(None)` when the file does not exist.
fn read_table(path: &std::path::Path) -> Result<Option<toml::Table>, String> {
    match fs::read_to_string(path) {
        Ok(text) => text.parse::<toml::Table>().map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Keep other edits made while a dialog was open, including other voice settings.
pub fn with_edits<T: Serialize + serde::de::DeserializeOwned>(current: &T, before: &T, after: &T) -> io::Result<T> {
    let mut merged = to_table(current)?;
    merge(&mut merged, &diff(&to_table(after)?, &to_table(before)?));
    toml::Value::Table(merged).try_into().map_err(io::Error::other)
}

fn to_table(cfg: &impl Serialize) -> io::Result<toml::Table> {
    match toml::Value::try_from(cfg).map_err(io::Error::other)? {
        toml::Value::Table(t) => Ok(t),
        _ => Err(io::Error::other(tr!("the configuration is not a table", "konfigurationen är ingen tabell"))),
    }
}

/// Put `over` on top of `base`, table by table.
fn merge(base: &mut toml::Table, over: &toml::Table) {
    for (key, value) in over {
        match (base.get_mut(key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            _ => {
                base.insert(key.clone(), value.clone());
            },
        }
    }
}

/// The values of `mine` that are not the same in `base`.
fn diff(mine: &toml::Table, base: &toml::Table) -> toml::Table {
    let mut out = toml::Table::new();
    for (key, value) in mine {
        match (value, base.get(key)) {
            (toml::Value::Table(a), Some(toml::Value::Table(b))) => {
                let d = diff(a, b);
                if !d.is_empty() {
                    out.insert(key.clone(), toml::Value::Table(d));
                }
            },
            (a, Some(b)) if a == b => {},
            (a, _) => {
                out.insert(key.clone(), a.clone());
            },
        }
    }
    out
}

pub const MIN_FONT_SIZE: f32 = 4.0;
pub const MAX_FONT_SIZE: f32 = 200.0;

/// Parse `#rrggbb` (or `rrggbb`) into `0x00RRGGBB`.
pub fn parse_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// Format a font size without a needless trailing ".0", with a decimal comma in Swedish.
pub fn fmt_size(size: f32) -> String {
    if (size - size.round()).abs() < 0.01 {
        format!("{}", size.round() as i32)
    } else if crate::lang::swedish() {
        format!("{:.1}", size).replace('.', ",")
    } else {
        format!("{:.1}", size)
    }
}

/// Parse a user-typed font size, accepting both `,` and `.` as decimal separator.
pub fn parse_size(s: &str) -> Option<f32> {
    let v: f32 = s.trim().trim_end_matches("pt").trim().replace(',', ".").parse().ok()?;
    (v.is_finite() && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&v)).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_hold_only_differences() {
        let base = Config::default();
        let mut mine = base.clone();
        mine.font_size = 14.0;
        mine.colors.background = "#000000".into();
        mine.voice.auto_enter = true;
        let mut d = diff(&to_table(&mine).unwrap(), &to_table(&base).unwrap());
        assert!(d.remove("voice").is_some());
        assert_eq!(d.get("font_size").and_then(|v| v.as_float()), Some(14.0));
        let colors = d.get("colors").and_then(|v| v.as_table()).unwrap();
        assert_eq!(colors.len(), 1);
        assert_eq!(d.len(), 2);

        let mut merged = to_table(&base).unwrap();
        merge(&mut merged, &d);
        let back: Config = toml::Value::Table(merged).try_into().unwrap();
        assert_eq!(back.font_size, 14.0);
        assert_eq!(back.colors.background, "#000000");
        assert_eq!(back.colors.foreground, base.colors.foreground);
        assert!(diff(&to_table(&base).unwrap(), &to_table(&base).unwrap()).is_empty());
    }

    #[test]
    fn reads_tab_groups() {
        let cfg: Config = toml::from_str(
            "[[group]]\nname = \"Enheter\"\n[[group.tab]]\nname = \"Router\"\ncommand = \"ssh admin@10.0.0.1\"\n\
             [[group.tab]]\ndir = \"~/x\"\n",
        )
        .unwrap();
        assert_eq!(cfg.groups.len(), 1);
        assert_eq!(cfg.groups[0].tabs.len(), 2);
        assert_eq!(cfg.groups[0].tabs[0].command, "ssh admin@10.0.0.1");
        assert_eq!(cfg.groups[0].tabs[1].dir, "~/x");
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert!(text.contains("[[group.tab]]"), "{text}");
    }

    #[test]
    fn hosts_have_their_own_tab_groups() {
        let group = |name: &str| TabGroup { name: name.into(), tabs: vec![GroupTab::default()] };
        let local = Config { groups: vec![group("Enheter")], ..Config::default() };
        let base = to_table(&local).unwrap();

        // A host without a profile has no groups, also not the local ones.
        let host: Config = toml::Value::Table(with_profile(base.clone(), &toml::Table::new())).try_into().unwrap();
        assert!(host.groups.is_empty());
        assert!(profile_table(&to_table(&host).unwrap(), &base, &toml::Table::new()).is_empty());

        // Its own groups go to its profile, even when they look like the local ones.
        let mut host = local.clone();
        host.groups = vec![group("Enheter"), group("Loggar")];
        let profile = profile_table(&to_table(&host).unwrap(), &base, &toml::Table::new());
        assert_eq!(profile.keys().collect::<Vec<_>>(), ["group"]);
        let back: Config = toml::Value::Table(with_profile(base.clone(), &profile)).try_into().unwrap();
        assert_eq!(back.groups, host.groups);
        host.groups = vec![group("Enheter")];
        assert!(profile_table(&to_table(&host).unwrap(), &base, &toml::Table::new()).contains_key("group"));
    }

    #[test]
    fn stale_window_only_saves_edited_fields() {
        let original = Config::default();
        let mut mine = original.clone();
        mine.font_size = 16.0;
        let mut recent = original.clone();
        recent.language = Language::Swedish;
        recent.voice.auto_enter = true;
        recent.remotes.push(RemoteHost { host: "extra.host".into(), ..RemoteHost::default() });
        let saved = with_edits(&recent, &original, &mine).unwrap();
        assert_eq!(saved.language, Language::Swedish);
        assert_eq!(saved.remotes, recent.remotes);
        assert!(saved.voice.auto_enter);
        assert_eq!(saved.font_size, 16.0);
        let mut edits = diff(&to_table(&mine).unwrap(), &to_table(&original).unwrap());
        let profile = "show_scrollbar = false".parse().unwrap();
        assert!(split_global_edits(&mut edits, &profile).is_empty());
        let host = apply_profile_edits(to_table(&recent).unwrap(), profile, &edits).unwrap();
        assert_eq!(host.len(), 2);
        assert_eq!(host["show_scrollbar"].as_bool(), Some(false));
        assert_eq!(host["font_size"].as_float(), Some(16.0));
    }

    #[test]
    fn concurrent_voice_dialogs_can_change_different_fields() {
        let original = VoiceConfig::default();
        let current = VoiceConfig { auto_enter: true, ..original.clone() };
        let edited = VoiceConfig { threshold: 800, ..original.clone() };
        let saved = with_edits(&current, &original, &edited).unwrap();
        assert_eq!(saved.threshold, 800);
        assert!(saved.auto_enter);
    }

    #[test]
    fn profile_file_names() {
        let name = |s: &str| Config::profile_path(s).file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name("janeway"), "janeway.toml");
        assert_eq!(name("root@192.0.2.10"), "root@192.0.2.10.toml");
        assert_eq!(name("../x y"), "_.._x_y.toml");
    }
}
