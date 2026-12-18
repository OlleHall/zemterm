//! User actions and keyboard shortcuts.

use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::config::{KeyBindingCfg, Language, TabBarMode, TabBarPosition, UiTheme};
use crate::lang::trf;
use crate::remote::Target;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    NewTab,
    NewWindow,
    CloseTab,
    CloseWindow,
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    GotoTab(usize),
    DetachTab,
    RenameTab,
    Copy,
    Paste,
    PasteSelection,
    SelectAll,
    FontBigger,
    FontSmaller,
    FontReset,
    FontSizeDialog,
    FontPicker,
    SaveFontAsDefault,
    SetFontSize(f32),
    SetFontFamily(String),
    SetEncoding(String),
    ResetEncoding,
    ScrollLineUp,
    ScrollLineDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollTop,
    ScrollBottom,
    ClearScrollback,
    ClearAndReset,
    /// Move the tab bar between top and bottom (saved to the config).
    ToggleTabBarPosition,
    OpenSettings,
    ToggleFullscreen,
    ShowMenu,
    /// Targets of drop-down menus opened from the settings dialog.
    SettingsEncoding(String),
    SettingsTabBar(TabBarMode),
    SettingsTabPos(TabBarPosition),
    SettingsTheme(UiTheme),
    SettingsLanguage(Language),
    /// Index into the settings dialog's list of color schemes.
    SettingsScheme(usize),
    /// New tab connected to `config.remotes[i]`.
    OpenRemote(usize, Target),
    /// A new zemterm window connected to `config.remotes[i]` (`zemterm --connect`).
    OpenRemoteWindow(usize),
    /// On a `--connect` host: show the host's window that has this terminal here.
    OpenHostWindow(u32),
    /// On a `--connect` host: close the window and end its tabs there too.
    CloseWindowEndTabs,
    /// List the tmux sessions of `config.remotes[i]` (its submenu opened).
    FetchRemote(usize),
    /// Open the list of remote hosts.
    ManageRemotes,
    /// Open the tabs of `config.groups[i]` in the window.
    OpenGroup(usize),
    /// Make a tab group of the window's tabs (opens the group dialog with it).
    SaveTabsAsGroup,
    SaveStartProfile,
    /// Open the tab group dialog.
    ManageGroups,
    /// Turn voice mode on or off.
    ToggleVoice,
    /// Open the voice mode settings.
    VoiceSettings,
    /// Unbinds a key.
    None,
}

const NAMES: &[(&str, Action)] = &[
    ("new_tab", Action::NewTab),
    ("new_window", Action::NewWindow),
    ("close_tab", Action::CloseTab),
    ("close_window", Action::CloseWindow),
    ("next_tab", Action::NextTab),
    ("prev_tab", Action::PrevTab),
    ("move_tab_left", Action::MoveTabLeft),
    ("move_tab_right", Action::MoveTabRight),
    ("detach_tab", Action::DetachTab),
    ("rename_tab", Action::RenameTab),
    ("copy", Action::Copy),
    ("paste", Action::Paste),
    ("paste_selection", Action::PasteSelection),
    ("select_all", Action::SelectAll),
    ("font_bigger", Action::FontBigger),
    ("font_smaller", Action::FontSmaller),
    ("font_reset", Action::FontReset),
    ("font_size_dialog", Action::FontSizeDialog),
    ("font_picker", Action::FontPicker),
    ("save_font_default", Action::SaveFontAsDefault),
    ("scroll_line_up", Action::ScrollLineUp),
    ("scroll_line_down", Action::ScrollLineDown),
    ("scroll_page_up", Action::ScrollPageUp),
    ("scroll_page_down", Action::ScrollPageDown),
    ("scroll_top", Action::ScrollTop),
    ("scroll_bottom", Action::ScrollBottom),
    ("clear_scrollback", Action::ClearScrollback),
    ("clear_and_reset", Action::ClearAndReset),
    ("toggle_tab_position", Action::ToggleTabBarPosition),
    ("settings", Action::OpenSettings),
    ("fullscreen", Action::ToggleFullscreen),
    ("show_menu", Action::ShowMenu),
    ("tab_groups", Action::ManageGroups),
    ("save_tab_group", Action::SaveTabsAsGroup),
    ("save_start_profile", Action::SaveStartProfile),
    ("toggle_voice", Action::ToggleVoice),
    ("voice_settings", Action::VoiceSettings),
    ("none", Action::None),
];

impl Action {
    pub fn from_name(name: &str) -> Option<Action> {
        let name = name.trim().to_ascii_lowercase().replace('-', "_");
        if let Some(n) = name.strip_prefix("goto_tab_") {
            return n.parse::<usize>().ok().filter(|n| (1..=99).contains(n)).map(Action::GotoTab);
        }
        NAMES.iter().find(|(n, _)| *n == name).map(|(_, a)| a.clone())
    }

    /// Scroll actions are passed through to applications using the alternate screen.
    pub fn is_scroll(&self) -> bool {
        matches!(
            self,
            Action::ScrollLineUp
                | Action::ScrollLineDown
                | Action::ScrollPageUp
                | Action::ScrollPageDown
                | Action::ScrollTop
                | Action::ScrollBottom
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum KeyName {
    Char(String),
    Named(NamedKey),
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyCombo {
    ctrl: bool,
    shift: bool,
    alt: bool,
    logo: bool,
    key: KeyName,
}

fn named_from_str(s: &str) -> Option<NamedKey> {
    let k = match s.to_ascii_lowercase().as_str() {
        "left" => NamedKey::ArrowLeft,
        "right" => NamedKey::ArrowRight,
        "up" => NamedKey::ArrowUp,
        "down" => NamedKey::ArrowDown,
        "pageup" | "pgup" => NamedKey::PageUp,
        "pagedown" | "pgdown" | "pgdn" => NamedKey::PageDown,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "insert" | "ins" => NamedKey::Insert,
        "delete" | "del" => NamedKey::Delete,
        "tab" => NamedKey::Tab,
        "enter" | "return" => NamedKey::Enter,
        "escape" | "esc" => NamedKey::Escape,
        "space" => NamedKey::Space,
        "backspace" => NamedKey::Backspace,
        "menu" | "contextmenu" => NamedKey::ContextMenu,
        "f1" => NamedKey::F1,
        "f2" => NamedKey::F2,
        "f3" => NamedKey::F3,
        "f4" => NamedKey::F4,
        "f5" => NamedKey::F5,
        "f6" => NamedKey::F6,
        "f7" => NamedKey::F7,
        "f8" => NamedKey::F8,
        "f9" => NamedKey::F9,
        "f10" => NamedKey::F10,
        "f11" => NamedKey::F11,
        "f12" => NamedKey::F12,
        _ => return None,
    };
    Some(k)
}

fn named_to_str(k: &NamedKey) -> String {
    match k {
        NamedKey::ArrowLeft => "Left".into(),
        NamedKey::ArrowRight => "Right".into(),
        NamedKey::ArrowUp => "Up".into(),
        NamedKey::ArrowDown => "Down".into(),
        NamedKey::PageUp => "PgUp".into(),
        NamedKey::PageDown => "PgDown".into(),
        NamedKey::ContextMenu => "Menu".into(),
        NamedKey::Space => "Space".into(),
        other => format!("{other:?}"),
    }
}

impl KeyCombo {
    pub fn parse(s: &str) -> Option<KeyCombo> {
        let s = s.trim();
        let (mods, key) = if let Some(rest) = s.strip_suffix("++") {
            (rest, "+")
        } else if s == "+" {
            ("", "+")
        } else {
            match s.rfind('+') {
                Some(i) => (&s[..i], &s[i + 1..]),
                None => ("", s),
            }
        };
        let mut combo =
            KeyCombo { ctrl: false, shift: false, alt: false, logo: false, key: KeyName::Char(String::new()) };
        for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => combo.ctrl = true,
                "shift" => combo.shift = true,
                "alt" | "meta" => combo.alt = true,
                "super" | "logo" | "win" => combo.logo = true,
                _ => return None,
            }
        }
        let key = key.trim();
        combo.key = if let Some(n) = named_from_str(key) {
            KeyName::Named(n)
        } else {
            let k = match key.to_ascii_lowercase().as_str() {
                "plus" => "+".to_string(),
                "minus" => "-".to_string(),
                "comma" => ",".to_string(),
                "period" => ".".to_string(),
                _ if key.chars().count() == 1 => key.to_lowercase(),
                _ => return None,
            };
            KeyName::Char(k)
        };
        Some(combo)
    }

    /// The combination of a key press, for shortcuts entered in a dialog. Keys that type text
    /// need Ctrl, Alt or Meta; function keys work alone. Modifiers alone give `None`.
    pub fn from_event(ev: &KeyEvent, mods: ModifiersState) -> Option<KeyCombo> {
        let key = match ev.key_without_modifiers() {
            Key::Named(n) => {
                named_from_str(&named_to_str(&n))?;
                KeyName::Named(n)
            },
            Key::Character(c) => {
                let c = c.to_lowercase();
                if c.chars().count() != 1 {
                    return None;
                }
                KeyName::Char(c)
            },
            _ => return None,
        };
        let combo = KeyCombo {
            ctrl: mods.control_key(),
            shift: mods.shift_key(),
            alt: mods.alt_key(),
            logo: mods.super_key(),
            key,
        };
        let function_key = matches!(
            combo.key,
            KeyName::Named(
                NamedKey::F1
                    | NamedKey::F2
                    | NamedKey::F3
                    | NamedKey::F4
                    | NamedKey::F5
                    | NamedKey::F6
                    | NamedKey::F7
                    | NamedKey::F8
                    | NamedKey::F9
                    | NamedKey::F10
                    | NamedKey::F11
                    | NamedKey::F12
            )
        );
        (combo.ctrl || combo.alt || combo.logo || function_key).then_some(combo)
    }

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.logo {
            s.push_str("Meta+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        match &self.key {
            KeyName::Char(c) => s.push_str(&c.to_uppercase()),
            KeyName::Named(n) => s.push_str(&named_to_str(n)),
        }
        s
    }

    fn matches(&self, ev: &KeyEvent, mods: ModifiersState) -> bool {
        if self.ctrl != mods.control_key() || self.alt != mods.alt_key() || self.logo != mods.super_key() {
            return false;
        }
        let shift = mods.shift_key();
        match &self.key {
            KeyName::Named(n) => {
                shift == self.shift
                    && (ev.logical_key == Key::Named(*n) || ev.key_without_modifiers() == Key::Named(*n))
            },
            KeyName::Char(want) => {
                // 1. Unshifted key of the active layout, exact modifiers.
                if let Key::Character(c) = ev.key_without_modifiers()
                    && shift == self.shift
                    && c.to_lowercase() == *want
                {
                    return true;
                }
                // 2. Produced (shifted) character; Shift may be needed to type symbols like '+'.
                if let Key::Character(c) = &ev.logical_key {
                    let alpha = want.chars().all(char::is_alphabetic);
                    if c.to_lowercase() == *want && (shift == self.shift || (!alpha && !self.shift)) {
                        return true;
                    }
                }
                // 3. Physical position for non-latin layouts.
                if shift == self.shift
                    && let Some(c) = physical_char(ev.physical_key)
                {
                    let latin = matches!(ev.key_without_modifiers(), Key::Character(ref s) if s.is_ascii());
                    if !latin && want.len() == 1 && want.starts_with(c) {
                        return true;
                    }
                }
                false
            },
        }
    }
}

/// Latin letter or digit of a physical key in the US layout.
pub fn physical_char(key: PhysicalKey) -> Option<char> {
    let PhysicalKey::Code(code) = key else { return None };
    let c = match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit0 => '0',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        _ => return None,
    };
    Some(c)
}

/// Konsole-like default shortcuts.
const DEFAULTS: &[(&str, &str)] = &[
    ("Ctrl+Shift+T", "new_tab"),
    ("Ctrl+Shift+N", "new_window"),
    ("Ctrl+Shift+W", "close_tab"),
    ("Ctrl+Shift+Q", "close_window"),
    ("Shift+Right", "next_tab"),
    ("Ctrl+PageDown", "next_tab"),
    ("Shift+Left", "prev_tab"),
    ("Ctrl+PageUp", "prev_tab"),
    ("Ctrl+Shift+Right", "move_tab_right"),
    ("Ctrl+Shift+Left", "move_tab_left"),
    ("Ctrl+Shift+L", "detach_tab"),
    ("Ctrl+Alt+S", "rename_tab"),
    ("Alt+1", "goto_tab_1"),
    ("Alt+2", "goto_tab_2"),
    ("Alt+3", "goto_tab_3"),
    ("Alt+4", "goto_tab_4"),
    ("Alt+5", "goto_tab_5"),
    ("Alt+6", "goto_tab_6"),
    ("Alt+7", "goto_tab_7"),
    ("Alt+8", "goto_tab_8"),
    ("Alt+9", "goto_tab_9"),
    ("Ctrl+Shift+C", "copy"),
    ("Ctrl+Shift+V", "paste"),
    ("Shift+Insert", "paste_selection"),
    ("Ctrl+Shift+A", "select_all"),
    ("Ctrl++", "font_bigger"),
    ("Ctrl+=", "font_bigger"),
    ("Ctrl+-", "font_smaller"),
    ("Ctrl+0", "font_reset"),
    ("Ctrl+Alt+F", "font_size_dialog"),
    ("Shift+Up", "scroll_line_up"),
    ("Shift+Down", "scroll_line_down"),
    ("Shift+PageUp", "scroll_page_up"),
    ("Shift+PageDown", "scroll_page_down"),
    ("Ctrl+Shift+Home", "scroll_top"),
    ("Ctrl+Shift+End", "scroll_bottom"),
    ("Ctrl+Shift+K", "clear_and_reset"),
    ("Ctrl+Shift+,", "settings"),
    ("Ctrl+Shift+F11", "fullscreen"),
    ("Menu", "show_menu"),
];

pub struct Bindings {
    list: Vec<(KeyCombo, Action)>,
}

impl Bindings {
    /// `voice` is the voice mode shortcut from its settings dialog.
    pub fn new(user: &[KeyBindingCfg], voice: &str) -> (Bindings, Vec<String>) {
        let mut errors = Vec::new();
        let mut list = Vec::new();
        // User bindings first so they take precedence (including "none").
        for b in user {
            match (KeyCombo::parse(&b.keys), Action::from_name(&b.action)) {
                (Some(k), Some(a)) => list.push((k, a)),
                (None, _) => errors.push(trf!("unknown key combination: {}", "okänd tangentkombination: {}", b.keys)),
                (_, None) => errors.push(trf!("unknown action: {}", "okänd action: {}", b.action)),
            }
        }
        if !voice.trim().is_empty() {
            match KeyCombo::parse(voice) {
                Some(k) => list.push((k, Action::ToggleVoice)),
                None => errors.push(trf!(
                    "unknown key combination for voice mode: {voice}",
                    "okänd tangentkombination för talläget: {voice}",
                )),
            }
        }
        for (keys, action) in DEFAULTS {
            let k = KeyCombo::parse(keys).expect("bad default key");
            let a = Action::from_name(action).expect("bad default action");
            list.push((k, a));
        }
        (Bindings { list }, errors)
    }

    pub fn lookup(&self, ev: &KeyEvent, mods: ModifiersState) -> Option<&Action> {
        self.list.iter().find(|(k, _)| k.matches(ev, mods)).map(|(_, a)| a)
    }

    /// Label of the first active shortcut for an action, for display in menus.
    pub fn shortcut(&self, action: &Action) -> Option<String> {
        self.list
            .iter()
            .filter(|(_, a)| a == action)
            .find(|(k, _)| self.list.iter().find(|(k2, _)| k2 == k).is_some_and(|(_, a2)| a2 == action))
            .map(|(k, _)| k.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_combos() {
        let c = KeyCombo::parse("Ctrl++").unwrap();
        assert!(c.ctrl && c.key == KeyName::Char("+".into()));
        let c = KeyCombo::parse("Ctrl+Shift+T").unwrap();
        assert!(c.ctrl && c.shift && c.key == KeyName::Char("t".into()));
        let c = KeyCombo::parse("Shift+PageUp").unwrap();
        assert!(c.shift && c.key == KeyName::Named(NamedKey::PageUp));
        assert_eq!(KeyCombo::parse("Ctrl+Shift+,").unwrap().label(), "Ctrl+Shift+,");
        assert!(KeyCombo::parse("Hyper+X").is_none());
    }

    #[test]
    fn voice_shortcut_overrides_defaults() {
        let (b, errors) = Bindings::new(&[], "Ctrl+Shift+K");
        assert!(errors.is_empty());
        assert_eq!(b.shortcut(&Action::ToggleVoice).as_deref(), Some("Ctrl+Shift+K"));
        assert_eq!(b.shortcut(&Action::ClearAndReset), None);
        let (b, _) = Bindings::new(&[], "");
        assert_eq!(b.shortcut(&Action::ToggleVoice), None);
    }

    #[test]
    fn action_names() {
        assert_eq!(Action::from_name("goto_tab_3"), Some(Action::GotoTab(3)));
        assert_eq!(Action::from_name("new-tab"), Some(Action::NewTab));
        assert_eq!(Action::from_name("bogus"), None);
    }
}
