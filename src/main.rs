//! zemterm – a fast terminal emulator with tabs.

mod actions;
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
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::{Event as TermEvent, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{ClipboardType, TermMode};
use alacritty_terminal::vte::ansi::Handler;
use arboard::{GetExtLinux, LinuxClipboardKind, SetExtLinux};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Fullscreen, Icon, UserAttentionType, Window, WindowId};

use crate::actions::{Action, Bindings};
use crate::canvas::{Canvas, Rect};
use crate::config::{Config, GroupTab, MAX_FONT_SIZE, MIN_FONT_SIZE, TabBarPosition, TabGroup, UiTheme, fmt_size};
use crate::dialog::{
    Dialog, DialogResult, FontPicker, GroupDialog, InputDialog, Outcome, PickerPurpose, RemoteDialog, SettingsDialog,
    VoiceDialog,
};
use crate::font::FontLibrary;
use crate::input::MouseKind;
use crate::lang::{tr, trf};
use crate::menu::{Menu, MenuEvent, MenuItem, MenuKind};
use crate::session::{Session, SessionId, SpawnParams, UserEvent};
use crate::theme::Theme;
use crate::window::{Palette, TabDrag, TermWindow, UI_FONT_PT, term_mode, u32_rgb};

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
    /// Tabs opened before the first connection was up: they give way to the windows the
    /// host kept (a window of only such tabs gets the first of them).
    fresh: Vec<SessionId>,
    /// The first connection is up and the host's windows were opened.
    restored: bool,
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
}

fn parse_args() -> Args {
    let mut args = Args { workdir: None, command: None, connect: None, group: None };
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
            s if s.starts_with("--connect=") => args.connect = Some(s[10..].to_string()).filter(|h| !h.trim().is_empty()),
            "--group" => args.group = it.next().filter(|g| !g.trim().is_empty()),
            s if s.starts_with("--group=") => args.group = Some(s[8..].to_string()).filter(|g| !g.trim().is_empty()),
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            },
            "-V" | "--version" => {
                println!("zemterm {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            },
            other => {
                eprint!("{}", trf!(
                    "zemterm: unknown option: {other}\n\n{}",
                    "zemterm: okänd flagga: {other}\n\n{}",
                    usage(),
                ));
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
        eprintln!("{}", trf!(
            "zemterm: error in the configuration, using the defaults: {err}",
            "zemterm: fel i konfigurationen, använder standardvärden: {err}",
        ));
    }
    // A connected process uses the host's profile on top of the configuration.
    let target = args.connect.as_deref().map(|c| agent::Target::resolve(c, &config.remotes));
    if let Some(t) = &target {
        let (cfg, err) = Config::load_profile(Some(&t.label));
        if let Some(err) = err {
            eprintln!("{}", trf!(
                "zemterm: error in the profile of {}: {err}",
                "zemterm: fel i profilen för {}: {err}",
                t.label,
            ));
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
            eprintln!("{}", trf!(
                "zemterm: cannot connect to the display: {err}",
                "zemterm: kan inte ansluta till fönstersystemet: {err}",
            ));
            std::process::exit(1);
        },
    };
    event_loop.set_control_flow(ControlFlow::Wait);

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
            fresh: Vec::new(),
            restored: false,
            sent_layout: None,
        }),
        window_seq: 0,
        initial_group: args.group,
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
        self.windows
            .iter()
            .find_map(|(wid, w)| w.tabs.iter().position(|t| t.id == id).map(|i| (*wid, i)))
    }

    fn spawn_session(&mut self, wid: WindowId, cwd: Option<PathBuf>, command: Option<Vec<String>>) -> Option<Session> {
        self.spawn_with(wid, cwd, command, None)
    }

    /// A tab for terminal `remote` of the --connect host (`cwd` for a new shell if it is gone).
    fn spawn_attached(&mut self, wid: WindowId, remote: u32, cwd: Option<PathBuf>) -> Option<Session> {
        self.spawn_with(wid, cwd, None, Some(remote))
    }

    fn spawn_with(&mut self, wid: WindowId, cwd: Option<PathBuf>, command: Option<Vec<String>>, attach: Option<u32>) -> Option<Session> {
        // On a --connect host the agent runs it; without one, plain ssh (where a directory
        // on the host can not be given).
        let (agent, cwd, command, title) = match &self.connect {
            None => (None, cwd, command, None),
            Some(c) if c.plain.is_some() => {
                let ssh = remote::plain_command(&c.target.host, command.as_deref());
                (None, None, Some(ssh), Some(c.target.label.clone()))
            },
            Some(_) => (self.agent_client(), cwd, command, None),
        };
        let fresh = agent.is_some() && attach.is_none() && command.is_none();
        let attach = attach.filter(|_| agent.is_some());
        let win = self.windows.get(&wid)?;
        let family = self.fonts.resolve_family(&self.config.font_family);
        let set = self.fonts.set(&family, self.config.font_size, win.scale);
        let (size, cell) = win.grid_for(&self.config, &self.fonts, set);
        let id = self.next_id;
        self.next_id += 1;
        let params = SpawnParams {
            id,
            cfg: &self.config,
            cwd,
            size,
            cell,
            font_family: family,
            font_size: self.config.font_size,
            proxy: self.proxy.clone(),
            command,
            agent,
            attach,
        };
        match Session::spawn(params) {
            Ok(mut s) => {
                // Plain ssh: the host's name rather than "dir : ssh" from here.
                s.host_title = title;
                if let Some(c) = self.connect.as_mut().filter(|c| fresh && !c.restored) {
                    c.fresh.push(s.id);
                }
                Some(s)
            },
            Err(err) => {
                eprintln!("{}", trf!(
                    "zemterm: could not start a terminal: {err}",
                    "zemterm: kunde inte starta terminal: {err}",
                ));
                None
            },
        }
    }

    fn create_window(&mut self, el: &ActiveEventLoop, cwd: Option<PathBuf>, session: Option<Session>) {
        let Some(wid) = self.new_window(el) else { return };
        // Started with --group: the window gets the group's tabs.
        let mut missing_group = None;
        if session.is_none()
            && let Some(name) = self.initial_group.take()
        {
            match self.find_group(&name) {
                Some(i) if self.open_group(wid, i) > 0 => return,
                Some(_) => {},
                None => missing_group = Some(name),
            }
        }
        let session = match session {
            Some(s) => Some(s),
            None => {
                let command = self.initial_command.take();
                self.spawn_session(wid, cwd, command)
            },
        };
        let Some(session) = session else {
            self.windows.remove(&wid);
            if self.windows.is_empty() {
                el.exit();
            }
            return;
        };
        let win = self.windows.get_mut(&wid).unwrap();
        win.tabs.push(session);
        win.active = 0;
        win.relayout(&self.config, &mut self.fonts);
        win.update_title();
        win.window.request_redraw();
        if let Some(name) = missing_group {
            let missing = trf!("There is no tab group called {name}", "Det finns ingen flikgrupp som heter {name}");
            win.show_osd_for(missing, Duration::from_secs(5));
        }
    }

    /// A new window without tabs yet.
    fn new_window(&mut self, el: &ActiveEventLoop) -> Option<WindowId> {
        // Size the window for the configured number of cells at scale 1 (winit applies DPI).
        let family = self.fonts.resolve_family(&self.config.font_family);
        let set = self.fonts.set(&family, self.config.font_size, 1.0);
        let ui_family = self.fonts.ui_family.clone();
        let ui = self.fonts.set(&ui_family, UI_FONT_PT, 1.0);
        let (cw, ch) = (self.fonts.get(set).cell_w, self.fonts.get(set).cell_h);
        let bar = if self.config.tab_bar == config::TabBarMode::Always { self.fonts.get(ui).cell_h + 16 } else { 0 };
        let sb = if self.config.show_scrollbar { 10 } else { 0 };
        let w = self.config.columns as i32 * cw + 6 + sb;
        let h = self.config.lines as i32 * ch + 6 + bar;

        let mut attrs = Window::default_attributes()
            .with_title("zemterm")
            .with_inner_size(LogicalSize::new(w as f64, h as f64))
            .with_min_inner_size(LogicalSize::new(240.0, 140.0))
            .with_window_icon(make_icon())
            .with_theme(Some(self.window_theme()));
        attrs = winit::platform::x11::WindowAttributesExtX11::with_name(attrs, "zemterm", "zemterm");
        attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, "zemterm", "zemterm");
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(err) => {
                eprintln!("{}", trf!(
                    "zemterm: could not create a window: {err}",
                    "zemterm: kunde inte skapa fönster: {err}",
                ));
                if self.windows.is_empty() {
                    el.exit();
                }
                return None;
            },
        };
        let mut tw = match TermWindow::new(window, &mut self.fonts) {
            Ok(tw) => tw,
            Err(err) => {
                eprintln!("{}", trf!(
                    "zemterm: could not create the drawing surface: {err}",
                    "zemterm: kunde inte skapa ritytan: {err}",
                ));
                if self.windows.is_empty() {
                    el.exit();
                }
                return None;
            },
        };
        let wid = tw.window.id();
        tw.voice = self.voice_phase();
        self.window_seq += 1;
        tw.seq = self.window_seq;
        if let Some(c) = &self.connect {
            tw.host = Some(c.target.label.clone());
            if !c.ready && c.plain.is_none() && c.client.is_some() {
                tw.show_osd_for(trf!("Connecting to {}…", "Ansluter till {}…", c.target.label), Duration::from_secs(60));
            }
        }
        self.windows.insert(wid, tw);
        Some(wid)
    }

    fn find_group(&self, name: &str) -> Option<usize> {
        let name = name.trim();
        let groups = &self.config.groups;
        groups.iter().position(|g| g.name == name).or_else(|| groups.iter().position(|g| g.name.eq_ignore_ascii_case(name)))
    }

    /// Add the tabs of tab group `i` to the window and show the first of them. Returns how
    /// many were opened.
    fn open_group(&mut self, wid: WindowId, i: usize) -> usize {
        let Some(group) = self.config.groups.get(i).cloned() else { return 0 };
        let Some(first) = self.windows.get(&wid).map(|w| w.tabs.len()) else { return 0 };
        // On a --connect host the agent knows what "~" is there.
        let on_host = self.connect.as_ref().is_some_and(|c| c.plain.is_none());
        // Several ssh connections: the first one goes ahead and the others wait until it is
        // known whether its key is in the agent, and if not until it is, so that the
        // passphrase is asked for once. Only when ssh adds keys to the agent, and here only
        // (on a --connect host they run there).
        let ssh: Vec<usize> = (0..group.tabs.len()).filter(|&i| sshkey::is_ssh(&group.tabs[i].command)).collect();
        let unlock = self.connect.is_none() && ssh.len() > 1 && sshkey::adds_keys(&group.tabs[ssh[0]].command);
        let (mut leader, mut waiting) = (None, Vec::new());
        let mut opened = 0;
        for (i, tab) in group.tabs.iter().enumerate() {
            let dir = match tab.dir.trim() {
                "" => "~",
                d => d,
            };
            let cwd = if on_host { PathBuf::from(dir) } else { pty::expand_home(dir) };
            let Some(mut session) = self.spawn_session(wid, Some(cwd), None) else { continue };
            if !tab.name.trim().is_empty() {
                session.group_title = Some(tab.name.trim().to_string());
            }
            if !tab.command.trim().is_empty() {
                session.set_startup(tab.command.trim().to_string());
            }
            let Some(win) = self.windows.get_mut(&wid) else { break };
            if unlock && ssh.contains(&i) {
                if leader.is_none() {
                    let name = if tab.name.trim().is_empty() { tab.command.trim() } else { tab.name.trim() };
                    leader = Some((session.id, session.pid(), name.to_string()));
                } else {
                    session.key_wait = true;
                    waiting.push(session.id);
                }
            }
            win.tabs.push(session);
            opened += 1;
        }
        if let Some((leader, shell, leader_name)) = leader
            && !waiting.is_empty()
        {
            self.key_wait_token += 1;
            let stop = Arc::new(AtomicBool::new(false));
            sshkey::watch(self.key_wait_token, shell, stop.clone(), self.proxy.clone());
            self.key_waits.push(KeyWait {
                token: self.key_wait_token,
                leader,
                leader_name,
                waiting,
                told: false,
                stop,
            });
        } else {
            // Nobody to wait for after all (a tab could not be started).
            for id in waiting {
                if let Some((w, i)) = self.find_session(id) {
                    self.windows.get_mut(&w).unwrap().tabs[i].key_wait = false;
                }
            }
        }
        if opened > 0
            && let Some(win) = self.windows.get_mut(&wid)
        {
            win.active = first;
            win.relayout(&self.config, &mut self.fonts);
            win.update_title();
            win.window.request_redraw();
        }
        opened
    }

    /// The agent of the first ssh of a tab group was asked for its key: let the waiting tabs
    /// connect once it is there (or there is no agent), or once that ssh is done without it
    /// (wrong passphrase, Ctrl+C, tab closed). Until then they say what they wait for, and
    /// the tab that asks for the passphrase is shown.
    fn on_ssh_key(&mut self, token: u64, found: Option<sshkey::Agent>) {
        let Some(i) = self.key_waits.iter().position(|w| w.token == token) else { return };
        let w = &self.key_waits[i];
        let leader = self.find_session(w.leader);
        let leader_done = leader.is_none_or(|(wid, t)| self.windows[&wid].tabs[t].startup_ended());
        match found {
            Some(sshkey::Agent::Keys | sshkey::Agent::Missing) => {},
            _ if leader_done => {},
            Some(sshkey::Agent::Empty) if !w.told => {
                let message = trf!(
                    "zemterm: waiting for the ssh key to be unlocked in the tab {}; Enter connects now",
                    "zemterm: väntar på att ssh-nyckeln låses upp i fliken {}; Enter ansluter direkt",
                    w.leader_name
                );
                for &id in &w.waiting {
                    if let Some((wid, t)) = self.find_session(id) {
                        self.windows[&wid].tabs[t].note(&message);
                    }
                }
                if let Some((wid, t)) = leader {
                    let win = self.windows.get_mut(&wid).unwrap();
                    win.active = t;
                    win.update_title();
                    win.window.request_redraw();
                }
                self.key_waits[i].told = true;
                return;
            },
            _ => return,
        }
        let w = self.key_waits.remove(i);
        w.stop.store(true, Ordering::Relaxed);
        for id in w.waiting {
            self.stop_key_wait(id);
        }
    }

    /// Let a tab waiting for the ssh key type its command.
    fn stop_key_wait(&mut self, id: SessionId) {
        if let Some((wid, i)) = self.find_session(id) {
            let win = self.windows.get_mut(&wid).unwrap();
            win.tabs[i].key_wait = false;
            win.window.request_redraw();
        }
        for w in &mut self.key_waits {
            w.waiting.retain(|&t| t != id);
            if w.waiting.is_empty() {
                w.stop.store(true, Ordering::Relaxed);
            }
        }
        self.key_waits.retain(|w| !w.waiting.is_empty());
    }

    /// A tab group of the window's tabs: their names, what runs in them and where; then the
    /// group dialog to name it.
    fn save_tabs_as_group(&mut self, wid: WindowId) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let tabs = win
            .tabs
            .iter()
            .map(|t| {
                let command = t
                    .running_command()
                    .map(|c| pty::shell_join(&c))
                    .or_else(|| t.launch.as_ref().map(|l| pty::shell_join(&l.command)))
                    .or_else(|| t.group_command.clone())
                    .unwrap_or_default();
                let dir = match (t.cwd(), t.home()) {
                    (Some(d), Some(h)) if d == h => String::new(),
                    (Some(d), Some(h)) => match d.strip_prefix(&h) {
                        Ok(rest) => format!("~/{}", rest.display()),
                        Err(_) => d.display().to_string(),
                    },
                    (Some(d), None) => d.display().to_string(),
                    (None, _) => String::new(),
                };
                let name = t.group_title.clone().or_else(|| t.custom_title.clone()).unwrap_or_default();
                GroupTab { name, command, dir }
            })
            .collect();
        let group = TabGroup { name: trf!("Tab group {}", "Flikgrupp {}", self.config.groups.len() + 1), tabs };
        win.menu = None;
        let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
        win.dialogs.push(Dialog::Groups(GroupDialog::with_new(&self.config.groups, profile, group)));
        win.window.request_redraw();
    }

    /// Submenu "Open Tab Group".
    fn group_items(&self) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = self
            .config
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                MenuItem::action(g.name.clone(), Action::OpenGroup(i)).shortcut(Some(lang::tabs(g.tabs.len())))
            })
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(MenuItem::action(tr!("Save Tabs as Group…", "Spara flikarna som grupp…"), Action::SaveTabsAsGroup));
        items.push(MenuItem::action(tr!("Manage Tab Groups…", "Hantera flikgrupper…"), Action::ManageGroups));
        items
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

    /// Start a tab running ssh (and tmux) for a remote host.
    /// The connection to the agent of a --connect host, connecting (again) when needed.
    fn agent_client(&mut self) -> Option<Arc<agent::Client>> {
        let c = self.connect.as_mut()?;
        if c.plain.is_some() {
            return None;
        }
        if let Some(client) = c.client.as_ref().filter(|c| !c.is_dead()) {
            return Some(client.clone());
        }
        c.generation += 1;
        c.ready = false;
        c.sent_layout = None;
        // The first connection waits with new tabs until it is known what the host kept.
        let hold = !c.restored;
        let client = agent::Client::connect(&c.target, c.generation, self.config.scrollback_lines, hold, self.proxy.clone());
        c.client = Some(client.clone());
        let notice = trf!("Connecting to {}…", "Ansluter till {}…", c.target.label);
        for win in self.windows.values_mut() {
            win.show_osd_for(notice.clone(), Duration::from_secs(60));
        }
        Some(client)
    }

    fn on_agent_event(&mut self, el: &ActiveEventLoop, generation: u64, ev: agent::Event) {
        let Some(c) = self.connect.as_mut() else { return };
        if c.generation != generation {
            return;
        }
        let label = c.target.label.clone();
        match ev {
            agent::Event::Status(text) => {
                for win in self.windows.values_mut() {
                    win.show_osd_for(text.clone(), Duration::from_secs(60));
                }
            },
            agent::Event::State(windows) => {
                let first = !c.ready;
                c.ready = true;
                c.host_windows = windows;
                if first {
                    for win in self.windows.values_mut() {
                        win.hide_osd();
                    }
                }
                if !c.restored {
                    c.restored = true;
                    self.restore_windows(el);
                }
                self.refresh_menus();
            },
            agent::Event::Taken { session, by } => {
                let Some((wid, idx)) = self.find_session(session) else { return };
                // Moved to another window on this computer: it is gone from here (the
                // terminal is not ended, the connection already forgot it). The window goes
                // with its last tab.
                if !by.is_empty() && by == agent::local_name() {
                    self.close_tab(el, wid, idx);
                    return;
                }
                let win = self.windows.get_mut(&wid).unwrap();
                let tab = &mut win.tabs[idx];
                tab.hold(&trf!(
                    "\x1b[0;1m[The tab is now shown on {by}]\x1b[0m  Enter: take it back   Esc: close the tab here\x1b[?25l",
                    "\x1b[0;1m[Fliken visas nu på {by}]\x1b[0m  Enter: hämta tillbaka   Esc: stäng fliken här\x1b[?25l"
                ));
                tab.lost = true;
                win.window.request_redraw();
            },
            agent::Event::Plain(why) => {
                c.plain = Some(why.clone());
                c.client = None;
                c.restored = true;
                c.fresh.clear();
                // Start the tabs again, now with ssh.
                let tabs: Vec<(WindowId, usize)> = self
                    .windows
                    .iter()
                    .flat_map(|(wid, w)| {
                        w.tabs.iter().enumerate().filter(|(_, t)| t.agent().is_some()).map(move |(i, _)| (*wid, i))
                    })
                    .collect();
                for (wid, idx) in tabs {
                    self.reconnect(wid, idx);
                }
                for win in self.windows.values_mut() {
                    win.show_osd_for(
                        trf!(
                            "zemterm-agent cannot be used on {label}:\n{why}\nThe tabs run plain ssh",
                            "zemterm-agent kan inte användas på {label}:\n{why}\nFlikarna körs med vanlig ssh"
                        ),
                        Duration::from_secs(6),
                    );
                }
            },
            agent::Event::Lost(why) => {
                let message = trf!(
                    "\x1b[0;1m[The connection to {label} was lost: {why}]\x1b[0m  Enter: connect again   Esc: close the tab here\x1b[?25l",
                    "\x1b[0;1m[Anslutningen till {label} bröts: {why}]\x1b[0m  Enter: anslut igen   Esc: stäng fliken här\x1b[?25l"
                );
                for win in self.windows.values_mut() {
                    win.hide_osd();
                    let mut changed = false;
                    for tab in &mut win.tabs {
                        if !tab.held && tab.agent().is_some_and(|a| a.generation == generation) {
                            tab.hold(&message);
                            tab.lost = true;
                            changed = true;
                        }
                    }
                    if changed {
                        win.window.request_redraw();
                    }
                }
            },
        }
    }

    /// Connect again and start new shells in every tab whose connection broke.
    fn reconnect_lost(&mut self) {
        let tabs: Vec<(WindowId, usize)> = self
            .windows
            .iter()
            .flat_map(|(wid, w)| w.tabs.iter().enumerate().filter(|(_, t)| t.lost).map(move |(i, _)| (*wid, i)))
            .collect();
        for (wid, idx) in tabs {
            self.reconnect(wid, idx);
        }
    }

    /// The first connection is up: the windows the host kept (closed, or shown by a computer
    /// that is gone) open again. A window with only the tabs opened while connecting gets the
    /// first of them instead.
    fn restore_windows(&mut self, el: &ActiveEventLoop) {
        let Some(c) = self.connect.as_mut() else { return };
        let fresh = std::mem::take(&mut c.fresh);
        let Some(client) = c.client.clone() else { return };
        let keep: Vec<proto::HostWindow> =
            c.host_windows.iter().filter(|w| w.owner == proto::Owner::Nobody).cloned().collect();
        if keep.is_empty() {
            client.release(&[]);
            return;
        }
        let reuse = self
            .windows
            .iter()
            .filter(|(_, w)| !w.tabs.is_empty() && w.tabs.iter().all(|t| fresh.contains(&t.id)))
            .min_by_key(|(_, w)| w.seq)
            .map(|(wid, _)| *wid);
        let given_up: Vec<SessionId> = reuse.map(|wid| self.windows[&wid].tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        client.release(&given_up);
        let mut keep = keep.into_iter();
        if let Some(wid) = reuse {
            let first = keep.next().unwrap();
            self.fill_window(el, wid, &first.layout, true);
        }
        for w in keep {
            if let Some(wid) = self.new_window(el) {
                self.fill_window(el, wid, &w.layout, false);
            }
        }
    }

    /// Show the terminals of a window of the host in window `wid` (instead of its tabs, with
    /// `replace`).
    fn fill_window(&mut self, el: &ActiveEventLoop, wid: WindowId, layout: &proto::WindowMeta, replace: bool) {
        let mut tabs = Vec::new();
        for t in &layout.tabs {
            let Some(mut s) = self.spawn_attached(wid, t.id, None) else { continue };
            s.custom_title = Some(t.custom.clone()).filter(|n| !n.is_empty());
            s.group_title = Some(t.group.clone()).filter(|n| !n.is_empty());
            tabs.push(s);
        }
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if replace {
            win.tabs = tabs;
        } else {
            win.tabs.extend(tabs);
        }
        if win.tabs.is_empty() {
            self.close_window(el, wid);
            return;
        }
        win.active = (layout.active as usize).min(win.tabs.len() - 1);
        win.relayout(&self.config, &mut self.fonts);
        win.update_title();
        win.window.request_redraw();
    }

    /// Show the host's window that has terminal `first` in a new window here (taking it from
    /// another computer that shows it).
    fn open_host_window(&mut self, el: &ActiveEventLoop, first: u32) {
        let Some(c) = &self.connect else { return };
        let Some(w) = c.host_windows.iter().find(|w| w.layout.tabs.iter().any(|t| t.id == first)).cloned() else {
            return;
        };
        if let Some(wid) = self.new_window(el) {
            self.fill_window(el, wid, &w.layout, false);
        }
    }

    /// The windows of the host that are not shown here, for the menu.
    fn host_window_items(&self) -> Vec<MenuItem> {
        let Some(c) = self.connect.as_ref().filter(|c| c.plain.is_none()) else { return Vec::new() };
        c.host_windows
            .iter()
            .filter(|w| w.owner != proto::Owner::Here && !w.layout.tabs.is_empty())
            .map(|w| {
                let mut titles: Vec<String> = w.titles.iter().filter(|t| !t.is_empty()).cloned().collect();
                if titles.len() > 4 {
                    titles.truncate(4);
                    titles.push("…".into());
                }
                let mut label = format!("{}: {}", lang::tabs(w.layout.tabs.len()), titles.join(", "));
                if let proto::Owner::Elsewhere(name) = &w.owner {
                    let name = if name.is_empty() { tr!("another computer", "en annan dator") } else { name };
                    label.push_str(&trf!(" (shown on {name})", " (visas på {name})"));
                }
                MenuItem::action(label, Action::OpenHostWindow(w.layout.tabs[0].id))
            })
            .collect()
    }

    /// Tell the agent which windows are shown here when that changed, so that it knows what
    /// to give back after a closed window or a lost connection.
    fn sync_layout(&mut self) {
        let Some(c) = self.connect.as_mut() else { return };
        let Some(client) = c.client.clone().filter(|cl| c.ready && !cl.is_dead()) else { return };
        let mut windows: Vec<&TermWindow> = self.windows.values().collect();
        windows.sort_by_key(|w| w.seq);
        let layout: Vec<proto::WindowMeta> = windows
            .into_iter()
            .filter_map(|w| {
                let mut active = 0;
                let mut tabs = Vec::new();
                for (i, t) in w.tabs.iter().enumerate() {
                    let here = !t.lost && t.agent().is_some_and(|a| a.generation == client.generation);
                    let Some(id) = t.remote.filter(|_| here) else { continue };
                    if i <= w.active {
                        active = tabs.len();
                    }
                    tabs.push(proto::TabMeta {
                        id,
                        custom: t.custom_title.clone().unwrap_or_default(),
                        group: t.group_title.clone().unwrap_or_default(),
                    });
                }
                (!tabs.is_empty()).then_some(proto::WindowMeta { tabs, active: active as u32 })
            })
            .collect();
        if c.sent_layout.as_ref() != Some(&layout) {
            client.layout(layout.clone());
            c.sent_layout = Some(layout);
        }
    }

    /// Start `zemterm --connect` for host number `i` as a process of its own.
    fn open_remote_window(&mut self, i: usize) {
        let Some(host) = self.config.remotes.get(i) else { return };
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("zemterm"));
        match std::process::Command::new(exe)
            .arg(format!("--connect={}", host.label()))
            .stdin(std::process::Stdio::null())
            .spawn()
        {
            // Reaped when it exits, so that it does not linger as a zombie.
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            },
            Err(err) => eprintln!("{}", trf!(
                "zemterm: could not start a new window: {err}",
                "zemterm: kunde inte starta nytt fönster: {err}",
            )),
        }
    }

    fn spawn_remote(&mut self, wid: WindowId, launch: remote::Launch) -> Option<Session> {
        let cwd = self.windows.get(&wid).and_then(|w| w.active_tab()).and_then(Session::cwd);
        let mut session = self.spawn_session(wid, cwd, Some(launch.command.clone()))?;
        session.set_prog_title(Some(launch.title.clone()));
        session.launch = Some(launch);
        Some(session)
    }

    fn open_remote(&mut self, wid: WindowId, host: usize, target: remote::Target) {
        let Some(host) = self.config.remotes.get(host) else { return };
        let launch = remote::Launch::new(host, &target);
        if let Some(session) = self.spawn_remote(wid, launch) {
            self.insert_tab(wid, session);
        }
    }

    /// Run a failed remote tab's command again in the same place. On a --connect host also
    /// a tab whose connection broke: a new shell in the directory it was in.
    fn reconnect(&mut self, wid: WindowId, idx: usize) {
        let Some(tab) = self.windows.get(&wid).and_then(|w| w.tabs.get(idx)) else { return };
        let (launch, cwd, remote) = (tab.launch.clone(), tab.cwd(), tab.remote);
        let names = (tab.custom_title.clone(), tab.group_title.clone());
        let plain = self.connect.as_ref().is_some_and(|c| c.plain.is_some());
        let session = match launch {
            Some(l) => self.spawn_remote(wid, l),
            // The terminal on the host is still there (or a shell starts where it was).
            None if self.connect.is_some() => match remote.filter(|_| !plain) {
                Some(r) => self.spawn_attached(wid, r, cwd),
                None => self.spawn_session(wid, cwd, None),
            },
            None => None,
        };
        let Some(mut session) = session else { return };
        (session.custom_title, session.group_title) = names;
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if idx < win.tabs.len() {
            win.tabs[idx] = session;
            win.relayout(&self.config, &mut self.fonts);
            win.update_title();
            win.window.request_redraw();
        }
    }

    fn fetch_remote(&mut self, host: usize) {
        // On a --connect host, ssh runs there.
        let via = self.connect.as_ref().filter(|c| c.plain.is_none()).and_then(|c| c.client.clone());
        if let Some(host) = self.config.remotes.get(host) {
            self.remotes.refresh(host, &self.proxy, via);
        }
    }

    /// The menu next to the new tab button: a local tab, then the remote hosts.
    fn new_tab_menu(&self) -> Vec<MenuItem> {
        let mut items = vec![
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab).shortcut(self.bindings.shortcut(&Action::NewTab)),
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

    fn voice_phase(&self) -> voice::Phase {
        match (&self.voice, self.voice_busy, self.voice_hearing) {
            (None, ..) => voice::Phase::Off,
            (Some(_), 1.., _) => voice::Phase::Working,
            (Some(_), 0, true) => voice::Phase::Hearing,
            (Some(_), 0, false) => voice::Phase::Listening,
        }
    }

    /// Show the voice mode state in every window.
    fn update_voice_ui(&mut self) {
        let phase = self.voice_phase();
        for win in self.windows.values_mut() {
            if win.voice != phase {
                // The tab bar may appear or disappear with voice mode.
                let resize = (win.voice == voice::Phase::Off) != (phase == voice::Phase::Off);
                win.voice = phase;
                if resize {
                    win.relayout(&self.config, &mut self.fonts);
                }
                win.window.request_redraw();
            }
        }
    }

    /// The window whose active tab gets dictated text.
    fn voice_window(&self) -> Option<WindowId> {
        self.focused_window
            .filter(|w| self.windows.contains_key(w))
            .or_else(|| self.windows.keys().next().copied())
    }

    /// A notice in the window that gets dictated text. Errors stay longer, to be read.
    fn voice_notice(&mut self, text: String, error: bool) {
        if let Some(win) = self.voice_window().and_then(|w| self.windows.get_mut(&w)) {
            if error {
                win.show_osd_for(text, Duration::from_secs(5));
            } else {
                win.show_osd(text);
            }
        }
    }

    fn start_voice(&mut self) {
        self.voice_gen += 1;
        self.voice = Some(voice::Voice::start(&self.config.voice, self.voice_gen, self.proxy.clone()));
        self.voice_hearing = false;
        self.voice_busy = 0;
        self.voice_last = None;
    }

    fn stop_voice(&mut self) {
        self.voice = None;
        self.voice_hearing = false;
        self.voice_busy = 0;
        self.voice_last = None;
    }

    fn toggle_voice(&mut self, wid: WindowId) {
        if self.voice.is_some() {
            self.stop_voice();
            self.voice_notice(tr!("Voice mode off", "Talläge av").into(), false);
        } else if self.config.voice.whisper_url.trim().is_empty() {
            self.open_voice_settings(wid);
            return;
        } else {
            self.focused_window = Some(wid);
            self.start_voice();
            self.voice_notice(tr!("Voice mode on", "Talläge på").into(), false);
        }
        self.update_voice_ui();
    }

    fn open_voice_settings(&mut self, wid: WindowId) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        win.menu = None;
        win.dialogs.push(Dialog::Voice(VoiceDialog::new(&self.config.voice)));
        win.window.request_redraw();
    }

    fn on_voice_event(&mut self, generation: u64, ev: voice::Event) {
        if generation != self.voice_gen || self.voice.is_none() {
            return;
        }
        match ev {
            voice::Event::Hearing(h) => self.voice_hearing = h,
            voice::Event::Busy(n) => self.voice_busy = n,
            voice::Event::Text(text) => self.paste_voice(&text),
            voice::Event::Error(e) => self.voice_notice(e, true),
            voice::Event::Failed(e) => {
                self.stop_voice();
                self.voice_notice(trf!("Voice mode was turned off\n{e}", "Talläget stängdes av\n{e}"), true);
            },
        }
        self.update_voice_ui();
    }

    /// Type dictated text in the active tab of the focused window.
    fn paste_voice(&mut self, text: &str) {
        let Some(wid) = self.voice_window() else { return };
        let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) else { return };
        if tab.held {
            return;
        }
        // Without bracketed paste a newline would run the command, so the text stays on one line.
        let bracketed = term_mode(tab).contains(TermMode::BRACKETED_PASTE);
        let mut clean: String = text
            .chars()
            .map(|c| if c == '\t' || (c == '\n' && !bracketed) { ' ' } else { c })
            .filter(|&c| c == '\n' || !c.is_control())
            .collect();
        clean = clean.trim().to_string();
        if clean.is_empty() {
            return;
        }
        if self.voice_last == Some(tab.id) {
            clean.insert(0, ' ');
        }
        tab.paste(&clean);
        if self.config.voice.auto_enter {
            tab.write_str("\r");
            self.voice_last = None;
        } else {
            self.voice_last = Some(tab.id);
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

    fn set_clipboard(&mut self, primary: bool, text: String) {
        if text.is_empty() {
            return;
        }
        if let Some(cb) = &mut self.clipboard {
            let res = if primary {
                cb.set().clipboard(LinuxClipboardKind::Primary).text(text)
            } else {
                cb.set_text(text)
            };
            if let Err(err) = res {
                eprintln!("{}", trf!("zemterm: clipboard: {err}", "zemterm: urklipp: {err}"));
            }
        }
    }

    fn get_clipboard(&mut self, primary: bool) -> Option<String> {
        let cb = self.clipboard.as_mut()?;
        if primary { cb.get().clipboard(LinuxClipboardKind::Primary).text().ok() } else { cb.get_text().ok() }
    }

    fn copy_selection(&mut self, wid: WindowId, primary: bool) {
        let text = self
            .windows
            .get(&wid)
            .and_then(|w| w.active_tab())
            .and_then(|t| t.term.lock().selection_to_string());
        if let Some(text) = text {
            self.set_clipboard(primary, text);
        }
    }

    fn paste(&mut self, wid: WindowId, primary: bool) {
        let Some(text) = self.get_clipboard(primary) else {
            // No text: a picture is saved as a file and its path pasted.
            if !primary {
                self.paste_image(wid, None);
            }
            return;
        };
        self.voice_last = None;
        if let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) {
            tab.paste(&text);
        }
    }

    /// Save the picture on the clipboard where the shell of the active tab runs and paste
    /// its path; `key` is typed instead when there is no picture.
    fn paste_image(&mut self, wid: WindowId, key: Option<String>) {
        let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) else { return };
        let suffix = if tab.runs_program(upload::IMAGE_PASTERS) { "" } else { " " };
        upload::start(tab.id, upload::Source::Clipboard { key }, tab.agent().cloned(), suffix, self.proxy.clone());
    }

    fn on_upload(&mut self, id: SessionId, ev: upload::Event) {
        let Some(win) = self.windows.values_mut().find(|w| w.tabs.iter().any(|t| t.id == id)) else { return };
        let Some(idx) = win.tabs.iter().position(|t| t.id == id) else { return };
        match ev {
            upload::Event::Busy(text) => win.show_osd_for(text, Duration::from_secs(60)),
            upload::Event::Key(key) => win.tabs[idx].write_str(&key),
            upload::Event::Done { result, busy } => {
                if busy.is_some() {
                    win.hide_osd();
                }
                match result {
                    Ok(text) => {
                        win.tabs[idx].paste(&text);
                        self.voice_last = None;
                    },
                    Err(why) => win.show_osd_for(why, Duration::from_secs(6)),
                }
            },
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
        tab.font_overridden =
            tab.font_family != default_family || (tab.font_size - self.config.font_size).abs() > 0.01;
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
    fn save_config(&self) {
        let res = match &self.connect {
            Some(c) => self.config.save_profile(&c.target.label),
            None => self.config.save(),
        };
        if let Err(err) = res {
            eprintln!("{}", trf!(
                "zemterm: could not save {}: {err}",
                "zemterm: kunde inte spara {}: {err}",
                Config::path().display(),
            ));
        }
    }

    /// Install a new configuration (from the settings dialog) and apply it everywhere.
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
        self.save_config();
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
                tab.font_overridden =
                    tab.font_family != family || (tab.font_size - self.config.font_size).abs() > 0.01;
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

    fn context_menu(&mut self, wid: WindowId) -> Vec<MenuItem> {
        let sc = |b: &Bindings, a: &Action| b.shortcut(a);
        let Some(win) = self.windows.get(&wid) else { return Vec::new() };
        let Some(tab) = win.active_tab() else { return Vec::new() };
        let has_sel = tab.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        let b = &self.bindings;
        let cur_size = tab.font_size;
        let cur_family = tab.font_family.clone();
        let def_family = self.fonts.resolve_family(&self.config.font_family);
        let def_size = self.config.font_size;

        let mut sizes: Vec<MenuItem> = [7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0, 40.0, 48.0]
            .iter()
            .map(|&s: &f32| {
                let label = if (s - def_size).abs() < 0.01 {
                    trf!("{} pt (default)", "{} pt (standard)", fmt_size(s))
                } else {
                    format!("{} pt", fmt_size(s))
                };
                MenuItem::action(label, Action::SetFontSize(s)).checked((s - cur_size).abs() < 0.01)
            })
            .collect();
        if !sizes.iter().any(|i| i.checked) {
            sizes.insert(0, MenuItem::action(format!("{} pt", fmt_size(cur_size)), Action::SetFontSize(cur_size)).checked(true));
        }

        let mut families = vec![
            MenuItem::action(trf!("Default ({def_family})", "Standard ({def_family})"), Action::SetFontFamily(def_family.clone()))
                .checked(cur_family == def_family),
            MenuItem::separator(),
        ];
        let mut list: Vec<String> = self.fonts.mono_families().to_vec();
        if !list.contains(&cur_family) {
            list.push(cur_family.clone());
            list.sort();
        }
        families.extend(
            list.into_iter()
                .map(|f| MenuItem::action(f.clone(), Action::SetFontFamily(f.clone())).checked(f == cur_family)),
        );

        let font_menu = vec![
            MenuItem::header(format!("{cur_family}, {} pt", fmt_size(cur_size))),
            MenuItem::separator(),
            MenuItem::action(tr!("Bigger", "Större"), Action::FontBigger).shortcut(sc(b, &Action::FontBigger)),
            MenuItem::action(tr!("Smaller", "Mindre"), Action::FontSmaller).shortcut(sc(b, &Action::FontSmaller)),
            MenuItem::action(tr!("Set Size…", "Ange storlek…"), Action::FontSizeDialog).shortcut(sc(b, &Action::FontSizeDialog)),
            MenuItem::action(trf!("Default Size ({} pt)", "Standardstorlek ({} pt)", fmt_size(def_size)), Action::FontReset)
                .shortcut(sc(b, &Action::FontReset))
                .enabled((cur_size - def_size).abs() > 0.01),
            MenuItem::submenu(tr!("Size", "Storlek"), sizes),
            MenuItem::separator(),
            MenuItem::submenu(tr!("Font", "Teckensnitt"), families),
            MenuItem::action(tr!("Choose Font…", "Välj teckensnitt…"), Action::FontPicker),
            MenuItem::separator(),
            MenuItem::action(tr!("Save as Default", "Spara som standard"), Action::SaveFontAsDefault)
                .enabled(cur_family != def_family || (cur_size - def_size).abs() > 0.01),
        ];

        let enc = tab.encoding();
        let mut enc_menu = vec![
            MenuItem::action(trf!("Default ({})", "Standard ({})", self.config.encoding), Action::ResetEncoding)
                .enabled(enc != self.config.encoding),
            MenuItem::separator(),
        ];
        enc_menu.extend(dialog::encoding_items(enc, Action::SetEncoding));

        let n_tabs = win.tabs.len();
        vec![
            MenuItem::action(tr!("Copy", "Kopiera"), Action::Copy).shortcut(sc(b, &Action::Copy)).enabled(has_sel),
            MenuItem::action(tr!("Paste", "Klistra in"), Action::Paste).shortcut(sc(b, &Action::Paste)),
            MenuItem::action(tr!("Select All", "Markera allt"), Action::SelectAll).shortcut(sc(b, &Action::SelectAll)),
            MenuItem::separator(),
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab).shortcut(sc(b, &Action::NewTab)),
            MenuItem::submenu(tr!("New Remote Tab", "Ny fjärrflik"), remote::hosts_menu(&self.config.remotes, &self.remotes)),
            MenuItem::submenu(tr!("Open Tab Group", "Öppna flikgrupp"), self.group_items()),
            MenuItem::action(tr!("New Window", "Nytt fönster"), Action::NewWindow).shortcut(sc(b, &Action::NewWindow)),
            MenuItem::separator(),
            MenuItem::submenu(tr!("Font and Size", "Teckensnitt och storlek"), font_menu),
            MenuItem::submenu(trf!("Character Encoding ({enc})", "Teckenkodning ({enc})"), enc_menu),
            MenuItem::separator(),
            MenuItem::action(tr!("Rename Tab…", "Byt namn på flik…"), Action::RenameTab).shortcut(sc(b, &Action::RenameTab)),
            MenuItem::action(tr!("Move Tab Left", "Flytta flik åt vänster"), Action::MoveTabLeft)
                .shortcut(sc(b, &Action::MoveTabLeft))
                .enabled(win.active > 0),
            MenuItem::action(tr!("Move Tab Right", "Flytta flik åt höger"), Action::MoveTabRight)
                .shortcut(sc(b, &Action::MoveTabRight))
                .enabled(win.active + 1 < n_tabs),
            MenuItem::action(tr!("Move Tab to New Window", "Flytta flik till nytt fönster"), Action::DetachTab)
                .shortcut(sc(b, &Action::DetachTab))
                .enabled(n_tabs > 1),
            MenuItem::separator(),
            MenuItem::action(tr!("Clear Scrollback and Reset", "Rensa historik och återställ"), Action::ClearAndReset)
                .shortcut(sc(b, &Action::ClearAndReset)),
            MenuItem::action(
                if win.fullscreen { tr!("Exit Full Screen", "Avsluta helskärm") } else { tr!("Full Screen", "Helskärm") },
                Action::ToggleFullscreen,
            )
            .shortcut(sc(b, &Action::ToggleFullscreen)),
            MenuItem::action(tr!("Voice Mode", "Talläge"), Action::ToggleVoice)
                .shortcut(sc(b, &Action::ToggleVoice))
                .checked(self.voice.is_some()),
            MenuItem::action(tr!("Settings…", "Inställningar…"), Action::OpenSettings).shortcut(sc(b, &Action::OpenSettings)),
            MenuItem::separator(),
            MenuItem::action(tr!("Close Tab", "Stäng flik"), Action::CloseTab).shortcut(sc(b, &Action::CloseTab)),
        ]
    }

    fn tab_menu(&self, wid: WindowId) -> Vec<MenuItem> {
        let b = &self.bindings;
        let Some(win) = self.windows.get(&wid) else { return Vec::new() };
        let n = win.tabs.len();
        let mut items = vec![
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab).shortcut(b.shortcut(&Action::NewTab)),
            MenuItem::submenu(tr!("New Remote Tab", "Ny fjärrflik"), remote::hosts_menu(&self.config.remotes, &self.remotes)),
            MenuItem::submenu(tr!("Open Tab Group", "Öppna flikgrupp"), self.group_items()),
            MenuItem::action(tr!("Rename…", "Byt namn…"), Action::RenameTab).shortcut(b.shortcut(&Action::RenameTab)),
            MenuItem::separator(),
            MenuItem::action(tr!("Move Left", "Flytta åt vänster"), Action::MoveTabLeft)
                .shortcut(b.shortcut(&Action::MoveTabLeft))
                .enabled(win.active > 0),
            MenuItem::action(tr!("Move Right", "Flytta åt höger"), Action::MoveTabRight)
                .shortcut(b.shortcut(&Action::MoveTabRight))
                .enabled(win.active + 1 < n),
            MenuItem::action(tr!("Move to New Window", "Flytta till nytt fönster"), Action::DetachTab)
                .shortcut(b.shortcut(&Action::DetachTab))
                .enabled(n > 1),
            MenuItem::separator(),
            MenuItem::action(
                match self.config.tab_bar_position {
                    TabBarPosition::Top => tr!("Show Tab Bar at the Bottom", "Visa flikraden nederst"),
                    TabBarPosition::Bottom => tr!("Show Tab Bar at the Top", "Visa flikraden överst"),
                },
                Action::ToggleTabBarPosition,
            )
            .shortcut(b.shortcut(&Action::ToggleTabBarPosition)),
            MenuItem::separator(),
            MenuItem::action(tr!("Close Tab", "Stäng flik"), Action::CloseTab).shortcut(b.shortcut(&Action::CloseTab)),
        ];
        // On a --connect host the tabs of a closed window keep running there.
        if self.connect.as_ref().is_some_and(|c| c.plain.is_none()) {
            let label = tr!("Close Window and End Its Tabs", "Stäng fönstret och avsluta flikarna");
            items.push(MenuItem::action(label, Action::CloseWindowEndTabs));
        }
        items
    }

    fn open_menu(&mut self, wid: WindowId, kind: MenuKind, x: f64, y: f64) {
        let items = self.menu_items(wid, kind);
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
        win.menu = Some(Menu::new(items, x, y, &mut self.fonts, win.ui, win.scale, bounds).with_kind(kind));
        win.window.set_cursor(CursorIcon::Default);
        win.window.request_redraw();
    }

    /// The menu of the arrow next to the new tab button.
    fn open_new_tab_menu(&mut self, wid: WindowId) {
        let items = self.new_tab_menu();
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
        let button = win.remote_rect.union(&win.plus_rect);
        let menu = Menu::at_button(items, button, &mut self.fonts, win.ui, win.scale, bounds);
        win.menu = Some(menu.with_kind(MenuKind::NewTab));
        // The menu takes the pointer, so the buttons would otherwise stay highlighted.
        win.plus_hover = false;
        win.remote_hover = false;
        win.window.set_cursor(CursorIcon::Default);
        win.window.request_redraw();
    }

    fn perform(&mut self, el: &ActiveEventLoop, wid: WindowId, action: Action) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        match action {
            Action::None => {},
            Action::NewTab => self.new_tab(wid),
            Action::NewWindow => {
                let cwd = win.active_tab().and_then(Session::cwd);
                self.create_window(el, cwd, None);
            },
            Action::CloseTab => {
                let i = win.active;
                self.close_tab(el, wid, i);
            },
            Action::CloseWindow => self.close_window(el, wid),
            Action::CloseWindowEndTabs => {
                for tab in &mut win.tabs {
                    tab.ending = true;
                }
                self.close_window(el, wid);
            },
            Action::OpenHostWindow(first) => self.open_host_window(el, first),
            Action::NextTab | Action::PrevTab => {
                let n = win.tabs.len();
                if n > 1 {
                    let i = if action == Action::NextTab { (win.active + 1) % n } else { (win.active + n - 1) % n };
                    self.activate_tab(wid, i);
                }
            },
            Action::GotoTab(n) => {
                if n >= 1 && n <= win.tabs.len() {
                    self.activate_tab(wid, n - 1);
                }
            },
            Action::MoveTabLeft => {
                if win.active > 0 {
                    win.tabs.swap(win.active, win.active - 1);
                    win.active -= 1;
                    win.window.request_redraw();
                }
            },
            Action::MoveTabRight => {
                if win.active + 1 < win.tabs.len() {
                    win.tabs.swap(win.active, win.active + 1);
                    win.active += 1;
                    win.window.request_redraw();
                }
            },
            Action::DetachTab => {
                if win.tabs.len() > 1 {
                    let i = win.active;
                    let s = win.tabs.remove(i);
                    win.active = i.min(win.tabs.len() - 1);
                    win.relayout(&self.config, &mut self.fonts);
                    win.window.request_redraw();
                    self.create_window(el, None, Some(s));
                }
            },
            Action::RenameTab => {
                if let Some(t) = win.active_tab() {
                    let cur = t.group_title.clone().or_else(|| t.custom_title.clone()).unwrap_or_default();
                    win.dialogs.push(Dialog::Input(InputDialog::rename_tab(&cur)));
                    win.window.request_redraw();
                }
            },
            Action::Copy => self.copy_selection(wid, false),
            Action::Paste => self.paste(wid, false),
            Action::PasteSelection => self.paste(wid, true),
            Action::SelectAll => {
                if let Some(t) = win.active_tab() {
                    let mut term = t.term.lock();
                    let (top, bottom, last) = (term.topmost_line(), term.bottommost_line(), term.last_column());
                    let mut sel = Selection::new(SelectionType::Lines, Point::new(top, Column(0)), Side::Left);
                    sel.update(Point::new(bottom, last), Side::Right);
                    term.selection = Some(sel);
                }
                win.window.request_redraw();
                self.copy_selection(wid, true);
            },
            Action::FontBigger | Action::FontSmaller => {
                if let Some(t) = win.active_tab() {
                    let step = if action == Action::FontBigger { 1.0 } else { -1.0 };
                    let size = (t.font_size + step).round();
                    self.set_tab_font(wid, None, Some(size));
                }
            },
            Action::FontReset => {
                let size = self.config.font_size;
                self.set_tab_font(wid, None, Some(size));
            },
            Action::SetFontSize(s) => self.set_tab_font(wid, None, Some(s)),
            Action::SetFontFamily(f) => self.set_tab_font(wid, Some(f), None),
            Action::FontSizeDialog => {
                if let Some(t) = win.active_tab() {
                    let d = InputDialog::font_size(t.font_size, self.config.font_size);
                    win.dialogs.push(Dialog::Input(d));
                    win.window.request_redraw();
                }
            },
            Action::FontPicker => {
                if let Some(t) = win.active_tab() {
                    let p = FontPicker::new(PickerPurpose::Tab, &self.fonts, &t.font_family, t.font_size);
                    win.dialogs.push(Dialog::FontPicker(p));
                    win.window.request_redraw();
                }
            },
            Action::SaveFontAsDefault => {
                if let Some(t) = win.active_tab() {
                    let mut cfg = self.config.clone();
                    cfg.font_family = t.font_family.clone();
                    cfg.font_size = t.font_size;
                    self.apply_settings(cfg);
                }
            },
            Action::SetEncoding(name) => {
                let default = self.config.encoding.clone();
                if let Some(t) = win.active_tab_mut() {
                    t.set_encoding(&name);
                    t.encoding_overridden = t.encoding() != default;
                }
            },
            Action::ResetEncoding => {
                let default = self.config.encoding.clone();
                if let Some(t) = win.active_tab_mut() {
                    t.set_encoding(&default);
                    t.encoding_overridden = false;
                }
            },
            Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollTop
            | Action::ScrollBottom => {
                if let Some(t) = win.active_tab() {
                    let scroll = match action {
                        Action::ScrollLineUp => Scroll::Delta(1),
                        Action::ScrollLineDown => Scroll::Delta(-1),
                        Action::ScrollPageUp => Scroll::PageUp,
                        Action::ScrollPageDown => Scroll::PageDown,
                        Action::ScrollTop => Scroll::Top,
                        _ => Scroll::Bottom,
                    };
                    t.term.lock().scroll_display(scroll);
                    win.window.request_redraw();
                }
            },
            Action::ClearScrollback => {
                if let Some(t) = win.active_tab() {
                    t.term.lock().grid_mut().clear_history();
                    win.window.request_redraw();
                }
            },
            Action::ClearAndReset => {
                if let Some(t) = win.active_tab() {
                    {
                        let mut term = t.term.lock();
                        term.grid_mut().clear_history();
                        term.reset_state();
                    }
                    // Ask the shell to redraw its prompt.
                    t.write_bytes(vec![0x0c]);
                    win.window.request_redraw();
                }
            },
            Action::OpenSettings => {
                if !win.dialogs.iter().any(|d| matches!(d, Dialog::Settings(_))) {
                    let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
                    win.dialogs.push(Dialog::Settings(SettingsDialog::new(&self.config, &self.fonts, profile)));
                    win.window.request_redraw();
                }
            },
            Action::ToggleFullscreen => {
                win.fullscreen = !win.fullscreen;
                win.window.set_fullscreen(win.fullscreen.then_some(Fullscreen::Borderless(None)));
            },
            Action::ShowMenu => {
                let (x, y) = if win.mouse.x > 0.0 || win.mouse.y > 0.0 {
                    (win.mouse.x, win.mouse.y)
                } else {
                    (win.width as f64 / 3.0, win.height as f64 / 3.0)
                };
                self.open_menu(wid, MenuKind::Context, x, y);
            },
            Action::SettingsEncoding(name) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_encoding(&name);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTabBar(mode) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_tab_bar(mode);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTabPos(pos) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_tab_pos(pos);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTheme(theme) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_ui_theme(theme);
                    win.window.request_redraw();
                }
            },
            Action::SettingsLanguage(language) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_language(language);
                    win.window.request_redraw();
                }
            },
            Action::OpenRemote(host, target) => self.open_remote(wid, host, target),
            Action::FetchRemote(host) => self.fetch_remote(host),
            Action::OpenRemoteWindow(host) => self.open_remote_window(host),
            Action::OpenGroup(i) => {
                win.menu = None;
                self.open_group(wid, i);
            },
            Action::SaveTabsAsGroup => self.save_tabs_as_group(wid),
            Action::ManageGroups => {
                win.menu = None;
                let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
                win.dialogs.push(Dialog::Groups(GroupDialog::new(&self.config.groups, profile)));
                win.window.request_redraw();
            },
            Action::ToggleVoice => self.toggle_voice(wid),
            Action::VoiceSettings => self.open_voice_settings(wid),
            Action::ManageRemotes => {
                win.menu = None;
                win.dialogs.push(Dialog::Remotes(RemoteDialog::new(&self.config.remotes)));
                win.window.request_redraw();
            },
            Action::SettingsScheme(index) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_scheme(index);
                    win.window.request_redraw();
                }
            },
            Action::ToggleTabBarPosition => {
                let mut cfg = self.config.clone();
                cfg.tab_bar_position = match cfg.tab_bar_position {
                    TabBarPosition::Top => TabBarPosition::Bottom,
                    TabBarPosition::Bottom => TabBarPosition::Top,
                };
                self.apply_settings(cfg);
            },
        }
        if let Some(w) = self.windows.get_mut(&wid) {
            w.update_title();
        }
    }

    fn handle_outcome(&mut self, wid: WindowId, out: Outcome) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        match out {
            Outcome::None => return,
            Outcome::Redraw => {},
            Outcome::Close => {
                win.dialogs.pop();
            },
            Outcome::OpenRemotes => {
                win.dialogs.push(Dialog::Remotes(RemoteDialog::new(&self.config.remotes)));
            },
            Outcome::OpenVoice => {
                win.dialogs.push(Dialog::Voice(VoiceDialog::new(&self.config.voice)));
            },
            Outcome::OpenFontPicker => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last() {
                    let p = FontPicker::new(PickerPurpose::Settings, &self.fonts, s.family(), s.size());
                    win.dialogs.push(Dialog::FontPicker(p));
                }
            },
            Outcome::Dropdown(items, anchor) => {
                let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
                win.menu = Some(Menu::dropdown(items, anchor, &mut self.fonts, win.ui, win.scale, bounds));
            },
            Outcome::Done(result) => {
                win.dialogs.pop();
                match result {
                    DialogResult::FontSize(v) => self.set_tab_font(wid, None, Some(v)),
                    DialogResult::RenameTab(name) => {
                        if let Some(t) = win.active_tab_mut() {
                            t.custom_title = (!name.is_empty()).then_some(name);
                            t.group_title = None;
                            t.set_prog_title(None);
                        }
                        win.update_title();
                    },
                    DialogResult::Font { family, size } => self.set_tab_font(wid, Some(family), Some(size)),
                    DialogResult::SettingsFont { family, size } => {
                        if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                            s.set_font(family, size);
                        }
                    },
                    DialogResult::Settings(mut cfg) => {
                        // The host list and voice mode are edited in their own dialogs.
                        cfg.remotes = self.config.remotes.clone();
                        cfg.voice = self.config.voice.clone();
                        cfg.groups = self.config.groups.clone();
                        self.apply_settings(*cfg);
                    },
                    DialogResult::Remotes(hosts) => {
                        self.config.remotes = hosts;
                        self.save_config();
                    },
                    DialogResult::Groups(groups) => {
                        self.config.groups = groups;
                        self.save_config();
                    },
                    DialogResult::Voice(v) => {
                        let changed = v != self.config.voice;
                        self.config.voice = v;
                        self.save_config();
                        let (bindings, errors) = Bindings::new(&self.config.keybindings, &self.config.voice.shortcut);
                        self.bindings = bindings;
                        for e in errors {
                            eprintln!("zemterm: {e}");
                        }
                        // Record with the new settings right away.
                        if changed && self.voice.is_some() {
                            self.stop_voice();
                            self.start_voice();
                            self.update_voice_ui();
                        }
                    },
                }
            },
        }
        self.redraw(wid);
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

    fn report_mouse(&self, wid: WindowId, button: u8, kind: MouseKind, col: usize, row: usize) {
        let Some(win) = self.windows.get(&wid) else { return };
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        if let Some(bytes) = input::mouse_report(mode, button, kind, col, row, win.mods) {
            tab.write_bytes(bytes);
        }
    }

    fn on_cursor_moved(&mut self, wid: WindowId, x: f64, y: f64) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        win.mouse.x = x;
        win.mouse.y = y;
        win.window.set_cursor_visible(true);
        if let Some(menu) = win.menu.as_mut() {
            if let MenuEvent::Redraw = menu.mouse_move(&mut self.fonts, x, y) {
                win.window.request_redraw();
            }
            self.run_menu_hook(wid);
            return;
        }
        if !win.dialogs.is_empty() {
            return;
        }
        let lay = win.layout(&self.config, &self.fonts);

        if let Some(drag) = win.mouse.tab_drag.as_mut() {
            if (x - drag.start_x).abs() > 6.0 {
                drag.moved = true;
            }
            if drag.moved && win.tab_rects.len() == win.tabs.len() {
                // Swap with a neighbour once the pointer passes its middle; with tabs of
                // different widths this does not swap back and forth.
                let from = drag.index;
                let mid = |r: Rect| r.x as f64 + r.w as f64 / 2.0;
                let target = if win.tab_rects.get(from + 1).is_some_and(|&r| x > mid(r)) {
                    from + 1
                } else if from > 0 && x < mid(win.tab_rects[from - 1]) {
                    from - 1
                } else {
                    from
                };
                if target != from {
                    let t = win.tabs.remove(from);
                    win.tabs.insert(target, t);
                    drag.index = target;
                    win.active = target;
                    win.window.request_redraw();
                }
            }
            return;
        }

        if let Some(grab) = win.mouse.sb_drag {
            let off = win.offset_for_thumb(lay.scrollbar, y - grab);
            if let Some(t) = win.active_tab() {
                let mut term = t.term.lock();
                let cur = term.grid().display_offset() as i32;
                term.scroll_display(Scroll::Delta(off as i32 - cur));
            }
            win.window.request_redraw();
            return;
        }

        // Hover state in the tab bar.
        let hover = win.tab_index_at(x, y);
        let close_hover = win.close_rects.iter().position(|r| r.contains(x, y));
        let plus_hover = win.plus_rect.contains(x, y);
        let remote_hover = win.remote_rect.contains(x, y);
        let voice_hover = win.voice_rect.contains(x, y);
        if hover != win.tab_hover
            || close_hover != win.close_hover
            || plus_hover != win.plus_hover
            || remote_hover != win.remote_hover
            || voice_hover != win.voice_hover
        {
            win.tab_hover = hover;
            win.close_hover = close_hover;
            win.plus_hover = plus_hover;
            win.remote_hover = remote_hover;
            win.voice_hover = voice_hover;
            win.window.request_redraw();
        }

        let in_term = lay.term.contains(x, y) || (win.mouse.selecting && !lay.tab_bar.contains(x, y));
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE) && !win.mods.shift_key();
        win.window.set_cursor(if in_term && !mouse_mode { CursorIcon::Text } else { CursorIcon::Default });

        if win.mouse.left_down && win.mouse.selecting {
            // Auto-scroll when dragging above or below the terminal.
            if y < lay.term.y as f64 {
                tab.term.lock().scroll_display(Scroll::Delta(1));
            } else if y > lay.term.bottom() as f64 {
                tab.term.lock().scroll_display(Scroll::Delta(-1));
            }
            if let Some((col, row, side)) = win.cell_at(&self.config, &mut self.fonts, x, y) {
                let point = win.grid_point(col, row);
                let tab = win.active_tab().unwrap();
                if let Some(sel) = tab.term.lock().selection.as_mut() {
                    sel.update(point, side);
                }
                win.window.request_redraw();
            }
            return;
        }

        if mouse_mode && lay.term.contains(x, y) {
            let motion = mode.contains(TermMode::MOUSE_MOTION)
                || (mode.contains(TermMode::MOUSE_DRAG) && win.mouse.report_button.is_some());
            if motion {
                if let Some((col, row, _)) = win.cell_at(&self.config, &mut self.fonts, x, y) {
                    if win.mouse.last_report_cell != Some((col, row)) {
                        win.mouse.last_report_cell = Some((col, row));
                        let button = win.mouse.report_button.unwrap_or(3);
                        self.report_mouse(wid, button, MouseKind::Motion, col, row);
                    }
                }
            }
        }
    }

    fn on_mouse_button(&mut self, el: &ActiveEventLoop, wid: WindowId, state: ElementState, button: MouseButton) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let (x, y) = (win.mouse.x, win.mouse.y);
        let pressed = state == ElementState::Pressed;

        if let Some(menu) = win.menu.as_mut() {
            if pressed {
                match menu.press(&mut self.fonts, x, y) {
                    MenuEvent::Close => {
                        win.menu = None;
                        win.window.request_redraw();
                    },
                    MenuEvent::Redraw => win.window.request_redraw(),
                    _ => {},
                }
                self.run_menu_hook(wid);
            } else if let MenuEvent::Activate(a) = menu.release(x, y) {
                win.menu = None;
                win.window.request_redraw();
                self.perform(el, wid, a);
            }
            return;
        }
        if let Some(d) = win.dialogs.last_mut() {
            if pressed && button == MouseButton::Left {
                let out = d.press(x, y);
                self.handle_outcome(wid, out);
            }
            return;
        }

        let lay = win.layout(&self.config, &self.fonts);

        // Click counting for double/triple clicks.
        if pressed && button == MouseButton::Left {
            let pos = (x as i32, y as i32);
            let near = (pos.0 - win.mouse.last_click_pos.0).abs() < 5 && (pos.1 - win.mouse.last_click_pos.1).abs() < 5;
            let quick = win.mouse.last_click.is_some_and(|t| t.elapsed().as_millis() < 400);
            win.mouse.click_count = if near && quick { win.mouse.click_count % 3 + 1 } else { 1 };
            win.mouse.last_click = Some(Instant::now());
            win.mouse.last_click_pos = pos;
        }
        let clicks = win.mouse.click_count;

        if !pressed && button == MouseButton::Left {
            win.mouse.left_down = false;
            win.mouse.tab_drag = None;
            if win.mouse.sb_drag.take().is_some() {
                win.window.request_redraw();
            }
        }

        // Tab bar.
        if pressed && lay.tab_bar.contains(x, y) {
            let tab = win.tab_index_at(x, y);
            let close = win.close_rects.iter().position(|r| r.contains(x, y));
            match button {
                MouseButton::Left => {
                    if win.voice_rect.contains(x, y) {
                        self.toggle_voice(wid);
                    } else if win.plus_rect.contains(x, y) {
                        self.new_tab(wid);
                    } else if win.remote_rect.contains(x, y) {
                        self.open_new_tab_menu(wid);
                    } else if let (Some(i), Some(c)) = (tab, close) {
                        if i == c {
                            self.close_tab(el, wid, i);
                        }
                    } else if let Some(i) = tab {
                        if clicks == 2 {
                            self.activate_tab(wid, i);
                            self.perform(el, wid, Action::RenameTab);
                        } else {
                            self.activate_tab(wid, i);
                            if let Some(w) = self.windows.get_mut(&wid) {
                                w.mouse.tab_drag = Some(TabDrag { index: i, start_x: x, moved: false });
                                w.mouse.left_down = true;
                            }
                        }
                    } else if clicks == 2 {
                        self.new_tab(wid);
                    }
                },
                MouseButton::Middle => {
                    if let Some(i) = tab {
                        self.close_tab(el, wid, i);
                    }
                },
                MouseButton::Right if win.voice_rect.contains(x, y) => self.open_voice_settings(wid),
                MouseButton::Right => {
                    let on_new_tab = win.plus_rect.contains(x, y) || win.remote_rect.contains(x, y);
                    if let Some(i) = tab {
                        self.activate_tab(wid, i);
                    }
                    if on_new_tab {
                        self.open_new_tab_menu(wid);
                    } else {
                        self.open_menu(wid, MenuKind::TabBar, x, y);
                    }
                },
                _ => {},
            }
            return;
        }

        // Scrollbar.
        if pressed && button == MouseButton::Left && lay.scrollbar.contains(x, y) {
            match win.thumb_rect(lay.scrollbar) {
                Some(th) if th.contains(x, y) => {
                    win.mouse.sb_drag = Some(y - th.y as f64);
                },
                Some(th) => {
                    if let Some(t) = win.active_tab() {
                        t.term.lock().scroll_display(if y < th.y as f64 { Scroll::PageUp } else { Scroll::PageDown });
                    }
                },
                None => {},
            }
            win.window.request_redraw();
            return;
        }

        // Terminal area.
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE) && !win.mods.shift_key();
        let cell = win.cell_at(&self.config, &mut self.fonts, x, y);
        let code = match button {
            MouseButton::Left => Some(0u8),
            MouseButton::Middle => Some(1),
            MouseButton::Right => Some(2),
            _ => None,
        };
        if mouse_mode && (lay.term.contains(x, y) || !pressed) {
            if let (Some((col, row, _)), Some(code)) = (cell, code) {
                if pressed {
                    win.mouse.report_button = Some(code);
                    self.report_mouse(wid, code, MouseKind::Press, col, row);
                } else if mode.intersects(TermMode::MOUSE_REPORT_CLICK | TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                    if let Some(w) = self.windows.get_mut(&wid) {
                        w.mouse.report_button = None;
                    }
                    self.report_mouse(wid, code, MouseKind::Release, col, row);
                }
            }
            return;
        }
        if !lay.term.contains(x, y) && pressed {
            return;
        }

        match (button, pressed) {
            (MouseButton::Left, true) => {
                let Some((col, row, side)) = cell else { return };
                let point = win.grid_point(col, row);
                let ty = match clicks {
                    2 => SelectionType::Semantic,
                    3 => SelectionType::Lines,
                    _ if win.mods.control_key() => SelectionType::Block,
                    _ => SelectionType::Simple,
                };
                {
                    let mut term = tab.term.lock();
                    match term.selection.as_mut() {
                        Some(sel) if win.mods.shift_key() && clicks == 1 => sel.update(point, side),
                        _ => term.selection = Some(Selection::new(ty, point, side)),
                    }
                }
                win.mouse.left_down = true;
                win.mouse.selecting = true;
                win.window.request_redraw();
                if clicks > 1 {
                    self.copy_selection(wid, true);
                }
            },
            (MouseButton::Left, false) => {
                if win.mouse.selecting {
                    let empty = {
                        let mut term = tab.term.lock();
                        let empty = term.selection.as_ref().is_none_or(|s| s.is_empty());
                        if empty {
                            term.selection = None;
                        }
                        empty
                    };
                    win.mouse.selecting = false;
                    if !empty {
                        self.copy_selection(wid, true);
                    }
                    self.redraw(wid);
                }
            },
            (MouseButton::Middle, true) => self.paste(wid, true),
            (MouseButton::Right, true) => {
                self.open_menu(wid, MenuKind::Context, x, y);
            },
            _ => {},
        }
    }

    fn on_wheel(&mut self, el: &ActiveEventLoop, wid: WindowId, delta: MouseScrollDelta) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let (x, y) = (win.mouse.x, win.mouse.y);
        let cell_h = win
            .active_tab()
            .map(|t| {
                let set = self.fonts.set(&t.font_family, t.font_size, win.scale);
                self.fonts.get(set).cell_h
            })
            .unwrap_or(16) as f64;
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy.round() as i32,
            MouseScrollDelta::PixelDelta(p) => {
                win.mouse.scroll_px += p.y;
                let n = (win.mouse.scroll_px / cell_h).trunc();
                win.mouse.scroll_px -= n * cell_h;
                n as i32
            },
        };
        if lines == 0 {
            return;
        }
        if let Some(menu) = win.menu.as_mut() {
            if let MenuEvent::Redraw = menu.wheel(x, y, lines) {
                win.window.request_redraw();
            }
            return;
        }
        if let Some(d) = win.dialogs.last_mut() {
            let out = d.wheel(lines * 3);
            self.handle_outcome(wid, out);
            return;
        }
        let lay = win.layout(&self.config, &self.fonts);
        if lay.tab_bar.contains(x, y) {
            self.perform(el, wid, if lines > 0 { Action::PrevTab } else { Action::NextTab });
            return;
        }
        if win.mods.control_key() {
            self.perform(el, wid, if lines > 0 { Action::FontBigger } else { Action::FontSmaller });
            return;
        }
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let shift = win.mods.shift_key();
        if mode.intersects(TermMode::MOUSE_MODE) && !shift {
            if let Some((col, row, _)) = win.cell_at(&self.config, &mut self.fonts, x, y) {
                let button = if lines > 0 { 64 } else { 65 };
                for _ in 0..lines.abs() {
                    self.report_mouse(wid, button, MouseKind::Press, col, row);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !shift {
            let seq = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            tab.write_str(&seq.repeat(lines.unsigned_abs() as usize * 3));
        } else {
            tab.term.lock().scroll_display(Scroll::Delta(lines * 3));
            win.window.request_redraw();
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
            let cwd = self.initial_cwd.take();
            self.create_window(el, cwd, None);
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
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
                if focused
                    && self.config.ui_theme == UiTheme::System
                    && theme::system_stamp() != self.theme_stamp
                {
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
                    } else if win.menu.is_none() {
                        if let Some(tab) = win.active_tab() {
                            tab.scroll_to_bottom();
                            tab.write_str(&text);
                        }
                    }
                }
            },
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(wid, position.x, position.y),
            WindowEvent::CursorLeft { .. } => {
                if let Some(win) = self.windows.get_mut(&wid) {
                    if win.tab_hover.is_some()
                        || win.close_hover.is_some()
                        || win.plus_hover
                        || win.remote_hover
                        || win.voice_hover
                    {
                        win.tab_hover = None;
                        win.close_hover = None;
                        win.plus_hover = false;
                        win.remote_hover = false;
                        win.voice_hover = false;
                        win.window.request_redraw();
                    }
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
