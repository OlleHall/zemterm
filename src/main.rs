//! zemterm – a fast terminal emulator with tabs.

mod actions;
mod clipboard;
mod commands;
mod connect;
mod dictation;
mod groups;
mod menus;
mod mouse;
mod profile;
mod tabs;

mod agent;
mod boxdraw;
mod canvas;
mod config;
mod dialog;
mod encoding;
mod font;
mod http;
mod inbox;
mod input;
// Shared with zemterm-agent, which sets the language from what zemterm tells it.
#[allow(dead_code)]
mod lang;
mod menu;
// Shared with zemterm-agent, which uses the other half of it.
#[allow(dead_code)]
mod proto;
mod pty;
mod queue;
mod remote;
mod schemes;
// Shared with zemterm-agent, which takes the pictures; zemterm only reads tab titles.
#[allow(dead_code)]
mod screen;
mod session;
mod sshkey;
mod theme;
mod upload;
mod voice;
mod window;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::{Event as TermEvent, WindowSize};
use alacritty_terminal::term::{ClipboardType, TermMode};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::platform::wayland::EventLoopExtWayland;
use winit::window::{Icon, UserAttentionType, WindowId};

use crate::actions::{Action, Bindings};
use crate::canvas::{Canvas, Rect};
use crate::config::{Config, MAX_FONT_SIZE, MIN_FONT_SIZE, UiTheme, fmt_size};
use crate::font::FontLibrary;
use crate::lang::{tr, trf};
use crate::menu::{Menu, MenuEvent, MenuItem, MenuKind};
use crate::session::{Session, SessionId, UserEvent};
use crate::theme::Theme;
use crate::window::{Palette, TermWindow, term_mode, u32_rgb};

struct App {
    config: Config,
    bindings: Bindings,
    fonts: FontLibrary,
    theme: Theme,
    /// Modification times of the desktop settings `theme` was read from.
    theme_stamp: Vec<Option<SystemTime>>,
    /// Next time tab titles derived from /proc are refreshed.
    title_poll: Instant,
    palette: Palette,
    windows: HashMap<WindowId, TermWindow>,
    proxy: EventLoopProxy<UserEvent>,
    clipboard: Option<arboard::Clipboard>,
    next_id: SessionId,
    initial_cwd: Option<PathBuf>,
    initial_command: Option<Vec<String>>,
    /// tmux sessions of the remote hosts.
    remotes: remote::Cache,
    /// Voice mode while it is on.
    voice: Option<voice::Voice>,
    /// Number of the current voice mode, to ignore results of an earlier one.
    voice_gen: u64,
    voice_hearing: bool,
    voice_busy: usize,
    /// Tab that got the last dictated text, while nothing else was typed there since. The
    /// next text gets a space in front.
    voice_last: Option<SessionId>,
    /// The window that had focus last; dictated text goes to its active tab.
    focused_window: Option<WindowId>,
    /// Set by `--connect`: every tab runs on this host.
    connect: Option<Connect>,
    /// `--group`: the tab group the first window opens with.
    initial_group: Option<String>,
    initial_profile: Option<profile::Profile>,
    wayland: bool,
    /// Tab groups whose ssh tabs wait for the ssh key.
    key_waits: Vec<KeyWait>,
    key_wait_token: u64,
    /// Numbers windows in the order they were opened.
    window_seq: u64,
}

/// A tab group whose first ssh tab unlocks the ssh key while its other ssh tabs wait, so
/// that the passphrase is asked for once (see `sshkey`).
struct KeyWait {
    token: u64,
    /// The tab that asks for the passphrase.
    leader: SessionId,
    /// Its name, for the waiting tabs.
    leader_name: String,
    waiting: Vec<SessionId>,
    /// The waiting tabs say why (once the key turned out to be locked).
    told: bool,
    stop: Arc<AtomicBool>,
}

/// The host of a `zemterm --connect` process and the connection to its agent.
struct Connect {
    target: agent::Target,
    client: Option<Arc<agent::Client>>,
    /// Number of the current connection; events of an earlier one are ignored.
    generation: u64,
    /// The agent answered.
    ready: bool,
    /// Why the agent can not be used; the tabs run plain ssh instead.
    plain: Option<String>,
    /// The windows on the host, as the agent last told.
    host_windows: Vec<proto::HostWindow>,
    /// What to restore on the first reply from the host.
    restore: Option<connect::Restore>,
    /// The windows last told to the agent.
    sent_layout: Option<Vec<proto::WindowMeta>>,
}

fn usage() -> &'static str {
    tr!(
        "\
Usage: zemterm [OPTIONS] [-e COMMAND [ARGUMENTS...]]

  -e, --command COMMAND    Run COMMAND in the first tab instead of the shell
      --workdir DIR        Start in DIR
      --connect HOST       Run all tabs on HOST (a name under Remote Connections or
                           an ssh destination), with HOST's own profile
      --group NAME         Open the tab group NAME
      --start-profile NAME Restore a saved window layout and its tabs
  -h, --help               Show this help
  -V, --version            Show the version

Configuration: ~/.config/zemterm/zemterm.toml
",
        "\
Användning: zemterm [FLAGGOR] [-e KOMMANDO [ARGUMENT...]]

  -e, --command KOMMANDO   Kör KOMMANDO i första fliken i stället för skalet
      --workdir KATALOG    Starta i KATALOG
      --connect VÄRD       Kör alla flikar på VÄRD (namn under Fjärranslutningar eller
                           ett ssh-mål), med VÄRDens egen profil
      --group NAMN         Öppna flikgruppen NAMN
      --start-profile NAMN Öppna en sparad fönsterlayout med flikar
  -h, --help               Visa denna hjälp
  -V, --version            Visa version

Konfiguration: ~/.config/zemterm/zemterm.toml
"
    )
}

struct Args {
    workdir: Option<PathBuf>,
    command: Option<Vec<String>>,
    connect: Option<String>,
    group: Option<String>,
    profile: Option<String>,
}

fn parse_args() -> Args {
    let mut args = Args { workdir: None, command: None, connect: None, group: None, profile: None };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-e" | "--command" | "-x" => {
                let rest: Vec<String> = it.by_ref().collect();
                // A single argument with spaces is treated as a shell command line.
                args.command = match rest.len() {
                    0 => None,
                    1 if rest[0].contains(' ') => Some(vec!["/bin/sh".into(), "-c".into(), rest[0].clone()]),
                    _ => Some(rest),
                };
            },
            "--workdir" | "-w" => args.workdir = it.next().map(PathBuf::from),
            s if s.starts_with("--workdir=") => args.workdir = Some(PathBuf::from(&s[10..])),
            "--connect" => args.connect = it.next().filter(|h| !h.trim().is_empty()),
            s if s.starts_with("--connect=") => {
                args.connect = Some(s[10..].to_string()).filter(|h| !h.trim().is_empty())
            },
            "--group" => args.group = it.next().filter(|g| !g.trim().is_empty()),
            s if s.starts_with("--group=") => args.group = Some(s[8..].to_string()).filter(|g| !g.trim().is_empty()),
            "--start-profile" => args.profile = Some(it.next().unwrap_or_default()),
            s if s.starts_with("--start-profile=") => args.profile = Some(s[16..].to_string()),
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            },
            "-V" | "--version" => {
                println!("zemterm {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            },
            other => {
                eprint!(
                    "{}",
                    trf!("zemterm: unknown option: {other}\n\n{}", "zemterm: okänd flagga: {other}\n\n{}", usage(),)
                );
                std::process::exit(2);
            },
        }
    }
    args
}

fn main() {
    let (mut config, err) = Config::load();
    config.language.apply();
    let args = parse_args();
    if let Some(err) = err {
        eprintln!(
            "{}",
            trf!(
                "zemterm: error in the configuration, using the defaults: {err}",
                "zemterm: fel i konfigurationen, använder standardvärden: {err}",
            )
        );
    }
    let initial_profile = args.profile.as_deref().map(|name| {
        if args.group.is_some() || args.command.is_some() || args.connect.is_some() {
            eprintln!(
                "{}",
                tr!(
                    "zemterm: --start-profile cannot be combined with --group, --connect or -e",
                    "zemterm: --start-profile kan inte kombineras med --group, --connect eller -e",
                )
            );
            std::process::exit(2);
        }
        profile::Profile::load(name, &config).unwrap_or_else(|err| {
            eprintln!("zemterm: --start-profile {name}: {err}");
            std::process::exit(2);
        })
    });
    // A connected process uses the host's profile on top of the configuration.
    let target = args.connect.as_deref().map(|c| agent::Target::resolve(c, &config.remotes));
    if let Some(t) = &target {
        let (cfg, err) = Config::load_profile(Some(&t.label));
        if let Some(err) = err {
            eprintln!(
                "{}",
                trf!("zemterm: error in the profile of {}: {err}", "zemterm: fel i profilen för {}: {err}", t.label,)
            );
        }
        config = cfg;
        config.language.apply();
    }
    let (bindings, errors) = Bindings::new(&config.keybindings, &config.voice.shortcut);
    for e in errors {
        eprintln!("zemterm: {e}");
    }

    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            eprintln!(
                "{}",
                trf!(
                    "zemterm: cannot connect to the display: {err}",
                    "zemterm: kan inte ansluta till fönstersystemet: {err}",
                )
            );
            std::process::exit(1);
        },
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    inbox::start_cleanup();

    let mut app = App {
        palette: Palette::new(&config.colors),
        theme_stamp: theme::system_stamp(),
        title_poll: Instant::now(),
        theme: Theme::resolve(config.ui_theme),
        config,
        bindings,
        fonts: FontLibrary::new(),
        windows: HashMap::new(),
        proxy: event_loop.create_proxy(),
        clipboard: arboard::Clipboard::new().ok(),
        next_id: 1,
        // The directory here means nothing on a --connect host.
        initial_cwd: args.workdir.or_else(|| if target.is_some() { None } else { std::env::current_dir().ok() }),
        initial_command: args.command,
        remotes: remote::Cache::default(),
        voice: None,
        voice_gen: 0,
        voice_hearing: false,
        voice_busy: 0,
        voice_last: None,
        focused_window: None,
        connect: target.map(|target| Connect {
            target,
            client: None,
            generation: 0,
            ready: false,
            plain: None,
            host_windows: Vec::new(),
            restore: Some(if args.group.is_some() {
                connect::Restore::Group
            } else {
                connect::Restore::All { placeholder: None }
            }),
            sent_layout: None,
        }),
        window_seq: 0,
        initial_group: args.group,
        initial_profile,
        wayland: event_loop.is_wayland(),
        key_waits: Vec::new(),
        key_wait_token: 0,
    };
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("zemterm: {err}");
    }
}

/// A small ">_" window icon.
fn make_icon() -> Option<Icon> {
    let n = 64;
    let mut px = vec![0u32; n * n];
    {
        let mut cv = Canvas::new(&mut px, n as i32, n as i32);
        cv.fill(Rect::new(4, 6, 56, 52), 0x31363b);
        cv.fill(Rect::new(6, 14, 52, 42), 0x232627);
        cv.fill(Rect::new(4, 6, 56, 6), 0x3daee9);
        cv.line(14.0, 24.0, 26.0, 33.0, 4.0, 0xfcfcfc);
        cv.line(26.0, 33.0, 14.0, 42.0, 4.0, 0xfcfcfc);
        cv.fill(Rect::new(30, 42, 18, 4), 0xfcfcfc);
    }
    let mut rgba = Vec::with_capacity(n * n * 4);
    for (i, p) in px.iter().enumerate() {
        let (x, y) = (i % n, i / n);
        let inside = (4..60).contains(&x) && (6..58).contains(&y);
        rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, if inside { 255 } else { 0 }]);
    }
    Icon::from_rgba(rgba, n as u32, n as u32).ok()
}

impl App {
    fn redraw(&self, wid: WindowId) {
        if let Some(w) = self.windows.get(&wid) {
            w.window.request_redraw();
        }
    }

    fn find_session(&self, id: SessionId) -> Option<(WindowId, usize)> {
        self.windows.iter().find_map(|(wid, w)| w.tabs.iter().position(|t| t.id == id).map(|i| (*wid, i)))
    }

    fn new_tab(&mut self, wid: WindowId) {
        let cwd = self.windows.get(&wid).and_then(|w| w.active_tab()).and_then(Session::cwd);
        let Some(session) = self.spawn_session(wid, cwd, None) else { return };
        self.insert_tab(wid, session);
    }

    /// Add a tab after the active one and switch to it.
    fn insert_tab(&mut self, wid: WindowId, session: Session) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let pos = (win.active + 1).min(win.tabs.len());
        win.tabs.insert(pos, session);
        win.active = pos;
        win.relayout(&self.config, &mut self.fonts);
        win.update_title();
        win.window.request_redraw();
    }

    /// The menu next to the new tab button: a local tab, then the remote hosts.
    fn new_tab_menu(&self) -> Vec<MenuItem> {
        let mut items = vec![
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab)
                .shortcut(self.bindings.shortcut(&Action::NewTab)),
            MenuItem::separator(),
        ];
        items.extend(remote::hosts_menu(&self.config.remotes, &self.remotes));
        items.push(MenuItem::separator());
        items.push(MenuItem::submenu(tr!("Open Tab Group", "Öppna flikgrupp"), self.group_items()));
        if let Some(c) = self.connect.as_ref().filter(|c| c.plain.is_none()) {
            let host = self.host_window_items();
            let label = trf!("Windows on {}", "Fönster på {}", c.target.label);
            let label = if host.is_empty() { trf!("{label} (no others)", "{label} (inga andra)") } else { label };
            items.push(MenuItem::submenu(label, host));
        }
        items
    }

    fn menu_items(&mut self, wid: WindowId, kind: MenuKind) -> Vec<MenuItem> {
        match kind {
            MenuKind::Context => self.context_menu(wid),
            MenuKind::TabBar => self.tab_menu(wid),
            MenuKind::NewTab => self.new_tab_menu(),
            MenuKind::Other => Vec::new(),
        }
    }

    /// Rebuild open menus that list remote hosts, e.g. when tmux sessions arrived.
    fn refresh_menus(&mut self) {
        let open: Vec<(WindowId, MenuKind)> = self
            .windows
            .iter()
            .filter_map(|(id, w)| w.menu.as_ref().map(|m| (*id, m.kind)))
            .filter(|(_, kind)| *kind != MenuKind::Other)
            .collect();
        for (wid, kind) in open {
            let items = self.menu_items(wid, kind);
            let Some(win) = self.windows.get_mut(&wid) else { continue };
            if let Some(menu) = win.menu.as_mut() {
                menu.update_items(&mut self.fonts, items);
                win.window.request_redraw();
            }
        }
    }

    /// Fetch what a submenu that just opened needs (the tmux sessions of a host).
    fn run_menu_hook(&mut self, wid: WindowId) {
        let hook = self.windows.get_mut(&wid).and_then(|w| w.menu.as_mut()).and_then(Menu::take_open_hook);
        if let Some(Action::FetchRemote(i)) = hook {
            self.fetch_remote(i);
        }
    }

    fn close_tab(&mut self, el: &ActiveEventLoop, wid: WindowId, idx: usize) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if idx >= win.tabs.len() {
            return;
        }
        // Closing a tab ends its terminal also on a --connect host.
        win.tabs.remove(idx).ending = true;
        win.menu = None;
        if win.tabs.is_empty() {
            self.close_window(el, wid);
            return;
        }
        if win.active > idx || win.active >= win.tabs.len() {
            win.active = win.active.saturating_sub(1);
        }
        win.mouse.tab_drag = None;
        win.tab_hover = None;
        win.close_hover = None;
        if let Some(t) = win.tabs.get_mut(win.active) {
            t.activity = false;
            t.bell = false;
        }
        win.relayout(&self.config, &mut self.fonts);
        win.window.request_redraw();
    }

    fn close_window(&mut self, el: &ActiveEventLoop, wid: WindowId) {
        self.windows.remove(&wid);
        if self.windows.is_empty() {
            el.exit();
        }
    }

    fn activate_tab(&mut self, wid: WindowId, idx: usize) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if idx < win.tabs.len() {
            win.active = idx;
            let t = &mut win.tabs[idx];
            t.activity = false;
            t.bell = false;
            win.window.request_redraw();
        }
    }

    /// Change the font of the active tab.
    fn set_tab_font(&mut self, wid: WindowId, family: Option<String>, size: Option<f32>) {
        let default_family = self.fonts.resolve_family(&self.config.font_family);
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let Some(tab) = win.tabs.get_mut(win.active) else { return };
        let family_changed = family.is_some();
        if let Some(f) = family {
            tab.font_family = self.fonts.resolve_family(&f);
        }
        if let Some(s) = size {
            tab.font_size = (s * 10.0).round() / 10.0;
            tab.font_size = tab.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        }
        tab.font_overridden = tab.font_family != default_family || (tab.font_size - self.config.font_size).abs() > 0.01;
        let mut notice = format!("{} pt", fmt_size(tab.font_size));
        if family_changed {
            notice = format!("{}  {notice}", tab.font_family);
        } else if (tab.font_size - self.config.font_size).abs() < 0.01 {
            notice.push_str(tr!(" (default)", " (standard)"));
        }
        win.relayout(&self.config, &mut self.fonts);
        win.show_osd(notice);
    }

    /// Save the configuration; on a --connect host what differs goes to the host's profile.
    fn save_config(&self, previous: &Config) {
        let host = self.connect.as_ref().map(|c| c.target.label.as_str());
        let res = self.config.save_changes(previous, host);
        if let Err(err) = res {
            eprintln!(
                "{}",
                trf!(
                    "zemterm: could not save {}: {err}",
                    "zemterm: kunde inte spara {}: {err}",
                    Config::path().display(),
                )
            );
        }
    }

    fn window_theme(&self) -> winit::window::Theme {
        if self.theme.dark { winit::window::Theme::Dark } else { winit::window::Theme::Light }
    }

    /// Re-read the UI theme (from the desktop settings when following the system).
    fn refresh_theme(&mut self) {
        self.theme_stamp = theme::system_stamp();
        let theme = Theme::resolve(self.config.ui_theme);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        let wt = self.window_theme();
        for win in self.windows.values() {
            win.window.set_theme(Some(wt));
            win.window.request_redraw();
        }
    }

    fn apply_settings(&mut self, new: Config) {
        let old = std::mem::replace(&mut self.config, new);
        // Before saving: the file's comments follow it too.
        self.config.language.apply();
        self.save_config(&old);
        if old.ui_theme != self.config.ui_theme {
            self.refresh_theme();
        }
        if old.colors != self.config.colors {
            self.palette = Palette::new(&self.config.colors);
        }
        if self.config.highlight_root {
            self.title_poll = Instant::now();
        }
        let family = self.fonts.resolve_family(&self.config.font_family);
        let term_cfg = session::term_config(&self.config);
        for win in self.windows.values_mut() {
            for tab in &mut win.tabs {
                if !tab.font_overridden {
                    tab.font_family = family.clone();
                    tab.font_size = self.config.font_size;
                }
                tab.font_overridden = tab.font_family != family || (tab.font_size - self.config.font_size).abs() > 0.01;
                if old.encoding != self.config.encoding && !tab.encoding_overridden {
                    tab.set_encoding(&self.config.encoding);
                }
                tab.encoding_overridden = tab.encoding() != self.config.encoding;
                tab.term.lock().set_options(term_cfg.clone());
                tab.root &= self.config.highlight_root;
            }
            win.relayout(&self.config, &mut self.fonts);
            win.window.request_redraw();
        }
    }

    fn on_key(&mut self, el: &ActiveEventLoop, wid: WindowId, ev: KeyEvent) {
        if ev.state != ElementState::Pressed {
            return;
        }
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let mods = win.mods;
        if let Some(menu) = win.menu.as_mut() {
            match menu.key(&mut self.fonts, &ev) {
                MenuEvent::Activate(a) => {
                    win.menu = None;
                    win.window.request_redraw();
                    self.perform(el, wid, a);
                },
                MenuEvent::Close => {
                    win.menu = None;
                    win.window.request_redraw();
                },
                MenuEvent::Redraw => win.window.request_redraw(),
                MenuEvent::None => {},
            }
            self.run_menu_hook(wid);
            return;
        }
        if let Some(d) = win.dialogs.last_mut() {
            let out = d.key(&ev, mods);
            self.handle_outcome(wid, out);
            return;
        }
        let Some(tab) = win.active_tab() else { return };
        if tab.held {
            let idx = win.active;
            match ev.logical_key {
                Key::Named(NamedKey::Enter) if tab.lost => self.reconnect_lost(),
                Key::Named(NamedKey::Enter) => self.reconnect(wid, idx),
                Key::Named(NamedKey::Escape) => self.close_tab(el, wid, idx),
                _ => {
                    if let Some(action) = self.bindings.lookup(&ev, mods).cloned() {
                        self.perform(el, wid, action);
                    }
                },
            }
            return;
        }
        // Enter in a tab that waits for the ssh key: connect now (and ask for it).
        if tab.key_wait && ev.logical_key == Key::Named(NamedKey::Enter) && !mods.shift_key() && !mods.control_key() {
            let id = tab.id;
            self.stop_key_wait(id);
            return;
        }
        let mode = term_mode(tab);
        if let Some(action) = self.bindings.lookup(&ev, mods).cloned() {
            let passthrough = action == Action::None || (action.is_scroll() && mode.contains(TermMode::ALT_SCREEN));
            if !passthrough {
                self.perform(el, wid, action);
                return;
            }
        }
        // Ctrl+V in Claude Code or Codex on a `--connect` host: they can not read the
        // clipboard there, so the picture on it is copied over and its path pasted.
        let ctrl_v = matches!(&ev.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("v"))
            && mods.control_key()
            && !mods.shift_key()
            && !mods.alt_key()
            && !mods.super_key();
        if ctrl_v && tab.agent().is_some() && tab.runs_program(upload::IMAGE_PASTERS) {
            let key = input::key_to_text(&ev, mods, mode);
            self.paste_image(wid, key);
            return;
        }
        if let Some(text) = input::key_to_text(&ev, mods, mode) {
            self.voice_last = None;
            tab.scroll_to_bottom();
            tab.write_str(&text);
            win.window.set_cursor_visible(false);
        }
    }

    fn on_term_event(&mut self, id: SessionId, ev: TermEvent) {
        let Some((wid, idx)) = self.find_session(id) else { return };
        match ev {
            TermEvent::Title(t) => {
                let win = self.windows.get_mut(&wid).unwrap();
                win.tabs[idx].set_osc_title(Some(t));
                win.update_title();
                win.window.request_redraw();
            },
            TermEvent::ResetTitle => {
                let win = self.windows.get_mut(&wid).unwrap();
                win.tabs[idx].set_osc_title(None);
                win.update_title();
                win.window.request_redraw();
            },
            TermEvent::Bell => {
                let win = self.windows.get_mut(&wid).unwrap();
                if !win.focused {
                    win.window.request_user_attention(Some(UserAttentionType::Informational));
                }
                if idx != win.active || !win.focused {
                    win.tabs[idx].bell = idx != win.active;
                    win.window.request_redraw();
                }
            },
            TermEvent::ClipboardStore(ty, text) => self.set_clipboard(ty == ClipboardType::Selection, text),
            TermEvent::ClipboardLoad(ty, fmt) => {
                let text = self.get_clipboard(ty == ClipboardType::Selection).unwrap_or_default();
                let tab = &self.windows[&wid].tabs[idx];
                tab.write_str(&fmt(&text));
            },
            TermEvent::ColorRequest(index, fmt) => {
                let tab = &self.windows[&wid].tabs[idx];
                let color = self.palette.c.get(index).copied().unwrap_or(0);
                tab.write_str(&fmt(u32_rgb(color)));
            },
            TermEvent::TextAreaSizeRequest(fmt) => {
                let win = &self.windows[&wid];
                let tab = &win.tabs[idx];
                let set = self.fonts.set(&tab.font_family, tab.font_size, win.scale);
                let f = self.fonts.get(set);
                let size = WindowSize {
                    num_lines: tab.size.rows as u16,
                    num_cols: tab.size.cols as u16,
                    cell_width: f.cell_w as u16,
                    cell_height: f.cell_h as u16,
                };
                tab.write_str(&fmt(size));
            },
            _ => {},
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn new_events(&mut self, _el: &ActiveEventLoop, _cause: StartCause) {
        // Checked on every wakeup, so that steady output cannot postpone the title poll.
        let now = Instant::now();
        for win in self.windows.values_mut() {
            if win.osd_due() {
                win.window.request_redraw();
            }
            // Tab group commands, once their shells are up.
            for tab in &mut win.tabs {
                tab.send_startup(now);
            }
        }
        if now < self.title_poll {
            return;
        }
        self.title_poll = now + Duration::from_secs(1);
        let check_root = self.config.highlight_root;
        for win in self.windows.values_mut() {
            let mut changed = false;
            for tab in &mut win.tabs {
                changed |= tab.poll_prog_title();
                changed |= tab.poll_osc_title();
                if check_root {
                    changed |= tab.poll_root();
                }
            }
            if changed || win.titles_changed() {
                win.update_title();
                win.window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.sync_layout();
        // Titles like "dir : program" and root highlighting come from /proc and need polling;
        // a pending title reset after a wrapper is checked more often.
        let tabs = || self.windows.values().flat_map(|w| w.tabs.iter());
        let fast = tabs().any(Session::prog_title_pending);
        let poll = fast
            || (self.config.highlight_root && tabs().next().is_some())
            || tabs().any(|t| t.automatic_title() || t.osc_title_from_job());
        if fast {
            self.title_poll = self.title_poll.min(Instant::now() + Duration::from_millis(100));
        }
        let osd = self.windows.values().filter_map(TermWindow::osd_wakeup).min();
        let startup = tabs().filter_map(Session::startup_due).min();
        let wake = [poll.then_some(self.title_poll), osd, startup].into_iter().flatten().min();
        el.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.windows.is_empty() {
            if let Some(profile) = self.initial_profile.take() {
                self.open_profile(el, profile);
            } else {
                let cwd = self.initial_cwd.take();
                self.create_window(el, cwd, None);
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ProfileLayout(wid, result) => self.finish_profile(wid, result),
            UserEvent::InputFull(id) => {
                if let Some((wid, _)) = self.find_session(id) {
                    self.windows.get_mut(&wid).unwrap().show_osd(
                        tr!("Input queue full, input skipped", "Indatakön är full, inmatningen hoppades över").into(),
                    );
                }
            },
            UserEvent::Wakeup(id) => {
                let Some((wid, idx)) = self.find_session(id) else { return };
                let win = self.windows.get_mut(&wid).unwrap();
                let tab = &mut win.tabs[idx];
                tab.dirty.store(false, std::sync::atomic::Ordering::Release);
                tab.note_output();
                if idx == win.active {
                    win.window.request_redraw();
                } else if !tab.activity {
                    tab.activity = true;
                    win.window.request_redraw();
                }
            },
            UserEvent::Term(id, ev) => self.on_term_event(id, ev),
            UserEvent::TabTitle(id, title) => {
                let Some((wid, idx)) = self.find_session(id) else { return };
                let win = self.windows.get_mut(&wid).unwrap();
                let title = title.trim();
                win.tabs[idx].set_prog_title((!title.is_empty()).then(|| title.to_string()));
                win.update_title();
                win.window.request_redraw();
            },
            UserEvent::Exited(id, code) => {
                let Some((wid, idx)) = self.find_session(id) else { return };
                let win = self.windows.get_mut(&wid).unwrap();
                let tab = &mut win.tabs[idx];
                if tab.failed(code) {
                    let code = code.unwrap_or(-1);
                    tab.hold(&trf!(
                        "\x1b[0;1m[The connection ended with code {code}]\x1b[0m  Enter: connect again   Esc: close the tab\x1b[?25l",
                        "\x1b[0;1m[Anslutningen avslutades med kod {code}]\x1b[0m  Enter: anslut igen   Esc: stäng fliken\x1b[?25l"
                    ));
                    win.window.request_redraw();
                } else {
                    self.close_tab(el, wid, idx);
                }
            },
            UserEvent::PtyClosed(id) => {
                // A remote tab waits for the exit code to tell a failure from a logout, and a tab
                // on a --connect host for the agent's report (or a broken connection).
                let Some((wid, idx)) = self.find_session(id) else { return };
                let tab = &self.windows[&wid].tabs[idx];
                if tab.launch.is_none() && tab.agent().is_none() {
                    self.close_tab(el, wid, idx);
                }
            },
            UserEvent::Voice(generation, ev) => self.on_voice_event(generation, ev),
            UserEvent::Agent(generation, ev) => self.on_agent_event(el, generation, ev),
            UserEvent::SshKey(token, unlocked) => self.on_ssh_key(token, unlocked),
            UserEvent::Upload(id, ev) => self.on_upload(id, ev),
            UserEvent::RemoteSessions(key, listing) => {
                self.remotes.store(&key, listing);
                self.refresh_menus();
            },
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, wid: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.close_window(el, wid),
            WindowEvent::Resized(size) => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    win.width = size.width.max(1);
                    win.height = size.height.max(1);
                    win.menu = None;
                    win.relayout(&self.config, &mut self.fonts);
                    win.window.request_redraw();
                }
            },
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    win.set_scale(scale_factor, &mut self.fonts);
                    win.relayout(&self.config, &mut self.fonts);
                    win.window.request_redraw();
                }
            },
            WindowEvent::Focused(focused) => {
                // Pick up a changed desktop color scheme when the user comes back.
                if focused && self.config.ui_theme == UiTheme::System && theme::system_stamp() != self.theme_stamp {
                    self.refresh_theme();
                }
                if focused {
                    self.focused_window = Some(wid);
                }
                if let Some(win) = self.windows.get_mut(&wid) {
                    win.focused = focused;
                    if !focused {
                        win.mods = Default::default();
                    }
                    if let Some(tab) = win.active_tab() {
                        let mode = {
                            let mut term = tab.term.lock();
                            term.is_focused = focused;
                            *term.mode()
                        };
                        if mode.contains(TermMode::FOCUS_IN_OUT) {
                            tab.write_bytes(if focused { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
                        }
                    }
                    win.window.request_redraw();
                }
            },
            WindowEvent::ModifiersChanged(m) => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    win.mods = m.state();
                }
            },
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => self.on_key(el, wid, event),
            WindowEvent::Ime(winit::event::Ime::Commit(text)) => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    if let Some(d) = win.dialogs.last_mut() {
                        d.insert_text(&text);
                        win.window.request_redraw();
                    } else if win.menu.is_none()
                        && let Some(tab) = win.active_tab()
                    {
                        tab.scroll_to_bottom();
                        tab.write_str(&text);
                    }
                }
            },
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(wid, position.x, position.y),
            WindowEvent::CursorLeft { .. } => {
                if let Some(win) = self.windows.get_mut(&wid)
                    && (win.tab_hover.is_some()
                        || win.close_hover.is_some()
                        || win.plus_hover
                        || win.remote_hover
                        || win.voice_hover)
                {
                    win.tab_hover = None;
                    win.close_hover = None;
                    win.plus_hover = false;
                    win.remote_hover = false;
                    win.voice_hover = false;
                    win.window.request_redraw();
                }
            },
            WindowEvent::MouseInput { state, button, .. } => self.on_mouse_button(el, wid, state, button),
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(el, wid, delta),
            WindowEvent::DroppedFile(path) => {
                if let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) {
                    if let Some(agent) = tab.agent() {
                        // The path here means nothing on the host: copy the file there.
                        let suffix = if tab.runs_program(upload::IMAGE_PASTERS) { "" } else { " " };
                        let source = upload::Source::File(path);
                        upload::start(tab.id, source, Some(agent.clone()), suffix, self.proxy.clone());
                    } else {
                        let p = path.to_string_lossy().replace('\'', "'\\''");
                        tab.write_str(&format!("'{p}' "));
                    }
                }
            },
            WindowEvent::RedrawRequested => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    win.render(&mut self.fonts, &self.config, &self.palette, &self.theme);
                }
            },
            _ => {},
        }
    }
}
