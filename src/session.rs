//! A terminal session: one shell process, its PTY and the emulator state. Each tab owns one.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Term, TermMode};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor, StdSyncHandler};
use winit::event_loop::EventLoopProxy;

use crate::agent;
use crate::config::{Config, CursorShapeCfg};
use crate::encoding::Codec;
use crate::lang::{tr, trf};
use crate::pty::{self, PollResult, WinSize};
use crate::screen::TitleScanner;
use crate::{queue, remote};

pub type SessionId = u64;

/// Events sent from session threads to the UI thread.
pub enum UserEvent {
    ProfileLayout(winit::window::WindowId, Result<Option<String>, String>),
    /// New output is available for the session.
    Wakeup(SessionId),
    InputFull(SessionId),
    /// An event emitted by the terminal emulator.
    Term(SessionId, TermEvent),
    /// The shell exited, with its exit code (`None` when killed by a signal).
    Exited(SessionId, Option<i32>),
    /// Reading the terminal ended (normally because the shell exited).
    PtyClosed(SessionId),
    /// A program set the tab title with `OSC 30` (empty = back to the automatic title).
    TabTitle(SessionId, String),
    /// tmux sessions of a remote host (keyed by `remote::key`).
    RemoteSessions(String, remote::Listing),
    /// Voice mode (numbered, so that a stopped one can be ignored).
    Voice(u64, crate::voice::Event),
    /// The connection to the agent of a `--connect` process (numbered like voice mode).
    Agent(u64, agent::Event),
    /// Tabs of a tab group wait for the ssh key (numbered): what the agent of the first ssh
    /// holds (`None` while that ssh has not started).
    SshKey(u64, Option<crate::sshkey::Agent>),
    /// A picture or file for the programs of a tab was saved (see `upload.rs`).
    Upload(SessionId, crate::upload::Event),
}

#[derive(Clone, Copy)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Clone)]
pub struct Listener {
    id: SessionId,
    proxy: EventLoopProxy<UserEvent>,
    writer: queue::Sender,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::PtyWrite(text) => {
                if !self.writer.try_send(text.into_bytes()) {
                    let _ = self.proxy.send_event(UserEvent::InputFull(self.id));
                }
            },
            TermEvent::Wakeup | TermEvent::MouseCursorDirty | TermEvent::CursorBlinkingChange => {},
            other => {
                let _ = self.proxy.send_event(UserEvent::Term(self.id, other));
            },
        }
    }
}

pub type SharedTerm = Arc<FairMutex<Term<Listener>>>;

/// Where the shell runs.
enum Backend {
    Local {
        master: OwnedFd,
        pid: i32,
        /// Dropping this wakes the reader thread so it can exit.
        _cancel: OwnedFd,
    },
    /// On the host of a `--connect` process, through its agent.
    Remote { client: Arc<agent::Client>, state: Arc<Mutex<agent::RemoteTerm>> },
}

pub struct Session {
    pub id: SessionId,
    pub term: SharedTerm,
    proxy: EventLoopProxy<UserEvent>,
    codec: Arc<Mutex<Codec>>,
    writer: queue::Sender,
    backend: Backend,
    /// The number of the terminal on a `--connect` host, also after the connection broke.
    pub remote: Option<u32>,
    /// The tab is closed for good: on a `--connect` host its terminal ends too (otherwise it
    /// keeps running there, e.g. when the window is closed).
    pub ending: bool,
    /// Set by the reader thread when new output arrived and a wakeup event is pending.
    pub dirty: Arc<AtomicBool>,
    /// Set by a program with `OSC 0/2`.
    osc_title: Option<String>,
    /// Foreground process group when `osc_title` was set.
    osc_pgrp: Option<i32>,
    /// Set by renaming the tab.
    pub custom_title: Option<String>,
    /// Set by a program with `OSC 30` (like Konsole's session name), e.g. a wrapper around ssh.
    pub prog_title: Option<String>,
    /// Process group that cleared `prog_title`; the title is kept until it leaves the
    /// foreground so that the wrapper's own name never flashes by.
    clear_pgrp: Option<i32>,
    pub font_family: String,
    pub font_size: f32,
    /// The font differs from the configured default (zoom or explicit choice).
    pub font_overridden: bool,
    pub encoding_overridden: bool,
    pub size: GridSize,
    pub bell: bool,
    pub activity: bool,
    /// The foreground job runs as root (the tab is drawn red).
    pub root: bool,
    /// Set for remote tabs, which can connect again after a failure.
    pub launch: Option<remote::Launch>,
    /// Original -e arguments if the agent connection falls back to plain ssh.
    pub initial_command: Option<Vec<String>>,
    /// The program ended and the tab was kept open to show why.
    pub held: bool,
    /// Shown instead of the automatic title, e.g. the host of a plain ssh tab.
    pub host_title: Option<String>,
    /// Command from a tab group, typed into the shell once it has drawn its prompt.
    startup: Option<String>,
    /// When the shell last printed something while `startup` waits.
    startup_output: Option<Instant>,
    /// When `startup` was typed.
    startup_sent: Option<Instant>,
    /// `startup` waits until another tab has unlocked the ssh key.
    pub key_wait: bool,
    /// The tab group command this tab was started with.
    pub group_command: Option<String>,
    /// Group name and position, so a saved layout can refer to an intact group.
    pub group_origin: Option<(String, usize)>,
    /// Name given in a tab group; it beats titles set by programs (like an ssh wrapper's).
    pub group_title: Option<String>,
    /// Held because the connection to the agent broke.
    pub lost: bool,
    started: Instant,
    title_cache: RefCell<(Option<Instant>, String)>,
}

pub fn term_config(cfg: &Config) -> TermConfig {
    let shape = match cfg.cursor_shape {
        CursorShapeCfg::Block => CursorShape::Block,
        CursorShapeCfg::Underline => CursorShape::Underline,
        CursorShapeCfg::Beam => CursorShape::Beam,
    };
    TermConfig {
        scrolling_history: cfg.scrollback_lines,
        default_cursor_style: CursorStyle { shape, blinking: false },
        ..TermConfig::default()
    }
}

pub struct SpawnParams<'a> {
    pub id: SessionId,
    pub cfg: &'a Config,
    pub cwd: Option<PathBuf>,
    pub size: GridSize,
    pub cell: (u16, u16),
    pub font_family: String,
    pub font_size: f32,
    pub proxy: EventLoopProxy<UserEvent>,
    /// Program and arguments to run instead of the shell.
    pub command: Option<Vec<String>>,
    /// Run on the host of this agent instead of here.
    pub agent: Option<Arc<agent::Client>>,
    /// Show this terminal of the agent's host instead of starting one (`cwd` is where a
    /// shell starts if it is gone).
    pub attach: Option<u32>,
}

impl Session {
    pub fn spawn(p: SpawnParams<'_>) -> io::Result<Session> {
        let SpawnParams { id, cfg, cwd, size, cell, font_family, font_size, proxy, command, agent, attach } = p;
        let command = command.filter(|c| !c.is_empty());
        let initial_command = agent.as_ref().and_then(|_| command.clone());
        let shell: Vec<String> = cfg.shell.split_whitespace().map(str::to_string).collect();
        let codec = Codec::new(&cfg.encoding);
        let encoding = codec.name();
        let codec = Arc::new(Mutex::new(codec));

        let (writer, write_rx) = queue::channel(queue::PTY_LIMIT);
        let listener = Listener { id, proxy: proxy.clone(), writer: writer.clone() };
        let term = Arc::new(FairMutex::new(Term::new(term_config(cfg), &size, listener)));
        let dirty = Arc::new(AtomicBool::new(false));
        let (t, c, d, px) = (term.clone(), codec.clone(), dirty.clone(), proxy.clone());

        let mut remote = None;
        let backend = match agent {
            Some(client) => {
                let (cols, rows) = (size.cols as u16, size.rows as u16);
                let (output, state, rid) = match attach {
                    Some(rid) => {
                        let (output, state) = client.attach(id, rid, cols, rows, cell, encoding, cwd.as_deref());
                        (output, state, rid)
                    },
                    // No command and no configured shell: the user's login shell on the host.
                    None => client.open(id, cols, rows, cell, encoding, cwd.as_deref(), &command.unwrap_or(shell)),
                };
                remote = Some(rid);
                // Everything sent to the shell goes through here so the UI never blocks.
                let c2 = client.clone();
                thread::Builder::new().name(format!("agent-write-{id}")).spawn(move || {
                    for data in write_rx {
                        c2.input(id, data.into_bytes());
                    }
                })?;
                thread::Builder::new()
                    .name(format!("agent-read-{id}"))
                    .spawn(move || reader_loop(id, Source::Remote(output), t, c, d, px))?;
                Backend::Remote { client, state }
            },
            None => {
                let (program, args) = match command {
                    Some(mut cmd) => {
                        let program = cmd.remove(0);
                        (program, cmd)
                    },
                    None if shell.is_empty() => (pty::default_shell(), Vec::new()),
                    None => (shell[0].clone(), shell[1..].to_vec()),
                };
                let win =
                    WinSize { cols: size.cols as u16, rows: size.rows as u16, cell_width: cell.0, cell_height: cell.1 };
                let spawned = match pty::spawn(&program, &args, cwd.as_deref(), win, false) {
                    Ok(s) => s,
                    Err(err) => {
                        eprintln!(
                            "{}",
                            trf!(
                                "zemterm: could not start {program}: {err}; using /bin/sh",
                                "zemterm: kunde inte starta {program}: {err}; använder /bin/sh",
                            )
                        );
                        pty::spawn("/bin/sh", &[], cwd.as_deref(), win, false)?
                    },
                };
                let pty::Spawned { master, mut child } = spawned;
                let pid = child.id() as i32;
                pty::set_utf8(master.as_raw_fd(), encoding == "UTF-8");
                let (cancel_rx, cancel_tx) = pty::cancel_pipe()?;

                // Writer thread: everything sent to the shell goes through here so the UI never blocks.
                let mut wfile = File::from(master.try_clone()?);
                thread::Builder::new().name(format!("pty-write-{id}")).spawn(move || {
                    for data in write_rx {
                        if wfile.write_all(data.bytes()).is_err() {
                            break;
                        }
                    }
                })?;

                // Reader thread: read, transcode, feed the parser, notify the UI.
                let file = File::from(master.try_clone()?);
                thread::Builder::new()
                    .name(format!("pty-read-{id}"))
                    .spawn(move || reader_loop(id, Source::Local { file, cancel: cancel_rx }, t, c, d, px))?;

                // Waiter thread: reap the child and report its exit.
                let proxy = proxy.clone();
                thread::Builder::new().name(format!("pty-wait-{id}")).spawn(move || {
                    let code = child.wait().ok().and_then(|s| s.code());
                    let _ = proxy.send_event(UserEvent::Exited(id, code));
                })?;
                Backend::Local { master, pid, _cancel: cancel_tx }
            },
        };

        Ok(Session {
            id,
            proxy,
            term,
            codec,
            writer,
            backend,
            remote,
            ending: false,
            dirty,
            osc_title: None,
            osc_pgrp: None,
            custom_title: None,
            prog_title: None,
            clear_pgrp: None,
            font_overridden: false,
            encoding_overridden: false,
            font_family,
            font_size,
            size,
            bell: false,
            activity: false,
            root: false,
            launch: None,
            initial_command,
            held: false,
            lost: false,
            host_title: None,
            startup: None,
            startup_output: None,
            startup_sent: None,
            key_wait: false,
            group_command: None,
            group_origin: None,
            group_title: None,
            started: Instant::now(),
            title_cache: RefCell::new((None, String::new())),
        })
    }

    /// Type `command` into the shell once it is ready (it then stays when the command ends).
    pub fn set_startup(&mut self, command: String) {
        self.group_command = Some(command.clone());
        self.startup = Some(command);
    }

    /// The shell printed something; the command waits until it has been quiet a moment.
    pub fn note_output(&mut self) {
        if self.startup.is_some() {
            self.startup_output = Some(Instant::now());
        }
    }

    /// When the startup command is to be typed: a moment after the prompt, or after a while
    /// in any case.
    pub fn startup_due(&self) -> Option<Instant> {
        if self.key_wait {
            return None;
        }
        self.startup.as_ref()?;
        let quiet = self.startup_output.map(|t| t + Duration::from_millis(250));
        let limit = self.started + Duration::from_secs(3);
        Some(quiet.map_or(limit, |q| q.min(limit)))
    }

    /// Type the startup command if it is due. Returns whether it was.
    pub fn send_startup(&mut self, now: Instant) -> bool {
        if self.startup_due().is_none_or(|t| t > now) {
            return false;
        }
        if let Some(cmd) = self.startup.take() {
            self.write_str(&format!("{cmd}\r"));
            self.startup_sent = Some(now);
        }
        true
    }

    /// The startup command was typed a while ago and has ended (or never got going).
    pub fn startup_ended(&self) -> bool {
        self.startup_sent.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) && self.running_command().is_none()
    }

    /// The command line running in the foreground, when it is not the shell itself.
    pub fn running_command(&self) -> Option<Vec<String>> {
        let fg = self.fg_pgrp()?;
        if fg == self.pid() {
            return None;
        }
        match &self.backend {
            Backend::Local { .. } => pty::job_command(fg),
            Backend::Remote { state, .. } => Some(state.lock().unwrap().info.cmdline.clone()).filter(|c| !c.is_empty()),
        }
    }

    /// Whether one of `programs` runs in the foreground: the name of the job, or of the
    /// script an interpreter runs (Codex from npm is `node …/bin/codex`).
    pub fn runs_program(&self, programs: &[&str]) -> bool {
        let Some(fg) = self.fg_pgrp().filter(|&p| p != self.pid()) else { return false };
        let leader = match &self.backend {
            Backend::Local { .. } => pty::process_name(fg),
            Backend::Remote { state, .. } => Some(state.lock().unwrap().info.name.clone()),
        };
        let base = |w: &str| Path::new(w).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let command = self.running_command().unwrap_or_default();
        let words: Vec<String> = command.iter().take(2).map(|w| base(w)).collect();
        let script = match words.as_slice() {
            [interpreter, script] if ["node", "bun", "deno"].iter().any(|i| interpreter.starts_with(i)) => {
                Some(script.clone())
            },
            _ => None,
        };
        leader.into_iter().chain(words.into_iter().take(1)).chain(script).any(|n| programs.contains(&n.as_str()))
    }

    /// Home directory where the shell runs (on the host for a `--connect` tab).
    pub fn home(&self) -> Option<PathBuf> {
        match &self.backend {
            Backend::Local { .. } => std::env::var_os("HOME").map(PathBuf::from),
            Backend::Remote { client, .. } => Some(client.home()).filter(|h| !h.is_empty()).map(PathBuf::from),
        }
    }

    /// The agent connection of a tab on a `--connect` host.
    pub fn agent(&self) -> Option<&Arc<agent::Client>> {
        match &self.backend {
            Backend::Remote { client, .. } => Some(client),
            Backend::Local { .. } => None,
        }
    }

    /// Process id of the shell (on the host for remote tabs; 0 until it has started).
    pub fn pid(&self) -> i32 {
        match &self.backend {
            Backend::Local { pid, .. } => *pid,
            Backend::Remote { state, .. } => state.lock().unwrap().pid,
        }
    }

    /// Process group in the foreground of the terminal.
    fn fg_pgrp(&self) -> Option<i32> {
        match &self.backend {
            Backend::Local { master, .. } => pty::foreground_pgrp(master.as_raw_fd()),
            Backend::Remote { state, .. } => Some(state.lock().unwrap().info.fg_pgrp).filter(|&p| p > 0),
        }
    }

    /// Write raw bytes to the shell.
    pub fn write_bytes(&self, data: Vec<u8>) {
        if !data.is_empty() && !self.writer.try_send(data) {
            let _ = self.proxy.send_event(UserEvent::InputFull(self.id));
        }
    }

    /// Write text to the shell, transcoded to the session encoding.
    pub fn write_str(&self, text: &str) {
        let bytes = self.codec.lock().unwrap().encode(text);
        self.write_bytes(bytes);
    }

    /// Paste text, honouring bracketed paste mode.
    pub fn paste(&self, text: &str) {
        self.paste_with_enter(text, false);
    }

    /// Keep a dictated command and its optional Enter together even under backpressure.
    pub fn paste_with_enter(&self, text: &str, enter: bool) {
        if text.is_empty() {
            return;
        }
        let mode = *self.term.lock().mode();
        let mut paste = if mode.contains(TermMode::BRACKETED_PASTE) {
            // Strip escape characters so pasted text cannot terminate the bracket early.
            let clean: String = text.chars().filter(|&c| c != '\x1b' && c != '\u{9b}').collect();
            format!("\x1b[200~{clean}\x1b[201~")
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r")
        };
        if enter {
            paste.push('\r');
        }
        self.write_str(&paste);
        self.scroll_to_bottom();
    }

    /// Whether a remote tab that just ended failed (ssh's own errors are 255, and a
    /// connection that ends at once with an error, like a missing tmux session, also counts),
    /// as opposed to logging out or detaching.
    pub fn failed(&self, code: Option<i32>) -> bool {
        self.launch.is_some()
            && code.is_some_and(|c| c == 255 || (c != 0 && self.started.elapsed() < Duration::from_secs(5)))
    }

    /// A line from zemterm itself below the shell's prompt; the shell does not see it, but
    /// is asked for a new prompt below it.
    pub fn note(&self, message: &str) {
        {
            let mut term = self.term.lock();
            term.scroll_display(Scroll::Bottom);
            let newline = if term.grid().cursor.point.column.0 > 0 { "\r\n" } else { "" };
            let mut parser: Processor<StdSyncHandler> = Processor::new();
            parser.advance(&mut *term, format!("{newline}\x1b[0;1m[{message}]\x1b[0m").as_bytes());
        }
        self.write_bytes(b"\r".to_vec());
    }

    /// Keep the tab after its program ended, with a message on a line of its own.
    pub fn hold(&mut self, message: &str) {
        self.held = true;
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        let newline = if term.grid().cursor.point.column.0 > 0 { "\r\n" } else { "" };
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        parser.advance(&mut *term, format!("{newline}{message}").as_bytes());
    }

    pub fn scroll_to_bottom(&self) {
        let mut term = self.term.lock();
        if term.grid().display_offset() != 0 {
            term.scroll_display(Scroll::Bottom);
        }
    }

    pub fn resize(&mut self, size: GridSize, cell: (u16, u16)) {
        if size.cols == self.size.cols && size.rows == self.size.rows {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        match &self.backend {
            Backend::Local { master, .. } => pty::set_size(
                master.as_raw_fd(),
                WinSize { cols: size.cols as u16, rows: size.rows as u16, cell_width: cell.0, cell_height: cell.1 },
            ),
            Backend::Remote { client, .. } => client.resize(self.id, size.cols as u16, size.rows as u16, cell),
        }
    }

    pub fn encoding(&self) -> &'static str {
        self.codec.lock().unwrap().name()
    }

    pub fn restore_encoding(&mut self, name: &str, default: &str) {
        if self.encoding() != name {
            *self.codec.lock().unwrap() = Codec::new(name);
            self.encoding_overridden = name != default;
        }
    }

    pub fn set_encoding(&self, name: &str) {
        let codec = Codec::new(name);
        match &self.backend {
            Backend::Local { master, .. } => pty::set_utf8(master.as_raw_fd(), codec.is_utf8()),
            Backend::Remote { client, .. } => client.set_encoding(self.id, codec.name()),
        }
        *self.codec.lock().unwrap() = codec;
    }

    /// Working directory of the foreground process (falls back to the shell). For a tab on a
    /// `--connect` host it is a directory there.
    pub fn cwd(&self) -> Option<PathBuf> {
        match &self.backend {
            Backend::Local { master, pid, .. } => {
                pty::foreground_pgrp(master.as_raw_fd()).and_then(pty::process_cwd).or_else(|| pty::process_cwd(*pid))
            },
            Backend::Remote { state, .. } => {
                let info = &state.lock().unwrap().info;
                [&info.cwd, &info.shell_cwd].into_iter().find(|d| !d.is_empty()).map(PathBuf::from)
            },
        }
    }

    /// Title shown in the tab bar and window title.
    pub fn title(&self) -> String {
        if let Some(t) = self.group_title.as_ref().filter(|t| !t.is_empty()) {
            return t.clone();
        }
        if let Some(t) = self.prog_title.as_ref().or(self.custom_title.as_ref()).filter(|t| !t.is_empty()) {
            return t.clone();
        }
        if let Some(t) = self.osc_title.as_ref().or(self.host_title.as_ref()).filter(|t| !t.trim().is_empty()) {
            return t.clone();
        }
        let mut cache = self.title_cache.borrow_mut();
        let fresh = cache.0.is_some_and(|t| t.elapsed() < Duration::from_millis(700));
        if !fresh {
            cache.1 = self.process_title();
            cache.0 = Some(Instant::now());
        }
        cache.1.clone()
    }

    /// Handle `OSC 30`: a title, or `None` to go back to the automatic title.
    pub fn set_prog_title(&mut self, title: Option<String>) {
        if title.is_some() || self.prog_title.is_none() {
            self.prog_title = title;
            self.clear_pgrp = None;
            return;
        }
        // A wrapper clears the title just before it exits; wait until the shell is back.
        match self.fg_pgrp() {
            Some(pgrp) if pgrp != self.pid() => self.clear_pgrp = Some(pgrp),
            _ => self.finish_clear(),
        }
    }

    pub fn prog_title_pending(&self) -> bool {
        self.clear_pgrp.is_some()
    }

    /// Complete a pending title reset once its sender left the foreground. Returns whether
    /// the title changed.
    pub fn poll_prog_title(&mut self) -> bool {
        match self.clear_pgrp {
            Some(pgrp) if self.fg_pgrp() != Some(pgrp) => {
                self.finish_clear();
                true
            },
            _ => false,
        }
    }

    fn finish_clear(&mut self) {
        self.prog_title = None;
        self.clear_pgrp = None;
        self.title_cache.borrow_mut().0 = None;
        self.poll_osc_title();
    }

    /// Handle `OSC 0/2`, or `None` when the terminal resets the title.
    pub fn set_osc_title(&mut self, title: Option<String>) {
        self.osc_title = title;
        self.osc_pgrp = self.fg_pgrp();
    }

    /// Whether `osc_title` was set by a job rather than the shell itself.
    pub fn osc_title_from_job(&self) -> bool {
        self.osc_title.is_some() && self.osc_pgrp.is_some_and(|p| p != self.pid())
    }

    /// Drop a title set by a job once the shell is back in the foreground: after ssh exits
    /// (or the connection drops) the remote shell's "root@host: ~" no longer applies.
    /// Returns whether the title changed.
    pub fn poll_osc_title(&mut self) -> bool {
        if !self.osc_title_from_job() || self.fg_pgrp() != Some(self.pid()) {
            return false;
        }
        self.osc_title = None;
        self.osc_pgrp = None;
        self.title_cache.borrow_mut().0 = None;
        true
    }

    /// Re-check whether the foreground job runs as root. Returns whether that changed.
    pub fn poll_root(&mut self) -> bool {
        let root = match &self.backend {
            Backend::Local { master, .. } => pty::foreground_is_root(master.as_raw_fd()),
            Backend::Remote { state, .. } => state.lock().unwrap().info.root,
        };
        std::mem::replace(&mut self.root, root) != root
    }

    /// Whether the title comes from /proc and has to be polled.
    pub fn automatic_title(&self) -> bool {
        self.prog_title.is_none()
            && self.custom_title.is_none()
            && self.osc_title.is_none()
            && self.host_title.is_none()
            && self.group_title.is_none()
    }

    /// Konsole style "dir : program".
    fn process_title(&self) -> String {
        let (prog, dir, home) = match &self.backend {
            Backend::Local { master, pid, .. } => {
                let pid = pty::foreground_pgrp(master.as_raw_fd()).unwrap_or(*pid);
                (pty::process_name(pid), pty::process_cwd(pid), std::env::var_os("HOME").map(PathBuf::from))
            },
            Backend::Remote { client, state } => {
                let info = &state.lock().unwrap().info;
                let some = |s: &String| (!s.is_empty()).then(|| s.clone());
                (some(&info.name), some(&info.cwd).map(PathBuf::from), some(&client.home()).map(PathBuf::from))
            },
        };
        let prog = prog.unwrap_or_else(|| tr!("shell", "skal").into());
        let dir = dir.map(|p| {
            if home.as_deref() == Some(p.as_path()) {
                "~".to_string()
            } else {
                p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
            }
        });
        match dir {
            Some(d) => format!("{d} : {prog}"),
            None => prog,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        match &self.backend {
            // Hang up the shell; bash forwards SIGHUP to its jobs. The reader thread is woken
            // through the cancel pipe (dropped with `self`) and closes its copy of the master.
            Backend::Local { pid, .. } => pty::send_hangup(*pid),
            // The agent does the same on the host, or keeps it for the next connection.
            Backend::Remote { client, .. } if self.ending => client.close(self.id),
            Backend::Remote { client, .. } => client.detach(self.id),
        }
    }
}

/// Where a reader thread gets the terminal output from.
enum Source {
    Local {
        file: File,
        cancel: OwnedFd,
    },
    /// Output relayed by the agent connection; ends when the sender is dropped.
    Remote(mpsc::Receiver<agent::Output>),
}

fn reader_loop(
    id: SessionId,
    mut source: Source,
    term: SharedTerm,
    codec: Arc<Mutex<Codec>>,
    dirty: Arc<AtomicBool>,
    proxy: EventLoopProxy<UserEvent>,
) {
    let mut buf = vec![0u8; 0x10000];
    let mut chunk: Vec<u8>;
    let mut decoded = Vec::with_capacity(0x10000);
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let mut titles = TitleScanner::default();
    let notify = |proxy: &EventLoopProxy<UserEvent>| {
        if !dirty.swap(true, Ordering::AcqRel) {
            let _ = proxy.send_event(UserEvent::Wakeup(id));
        }
    };

    loop {
        let timeout =
            parser.sync_timeout().sync_timeout().map(|deadline| deadline.saturating_duration_since(Instant::now()));
        let mut normalized = false;
        let input: &[u8] = match &mut source {
            Source::Local { file, cancel } => {
                let ms = timeout.map_or(-1, |t| t.as_millis() as i32);
                match pty::poll2(file.as_raw_fd(), cancel.as_raw_fd(), ms) {
                    PollResult::Cancelled | PollResult::Error => return,
                    PollResult::Timeout => {
                        parser.stop_sync(&mut *term.lock());
                        notify(&proxy);
                        continue;
                    },
                    PollResult::Readable => {},
                }
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => &buf[..n],
                    Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {
                        continue;
                    },
                    Err(_) => break,
                }
            },
            Source::Remote(rx) => {
                let next = match timeout {
                    Some(t) => rx.recv_timeout(t),
                    None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                };
                match next {
                    Ok(data) => {
                        normalized = data.utf8;
                        chunk = data.data;
                        &chunk
                    },
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        parser.stop_sync(&mut *term.lock());
                        notify(&proxy);
                        continue;
                    },
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            },
        };
        let bytes: &[u8] = {
            let mut codec = codec.lock().unwrap();
            if normalized || codec.is_utf8() {
                input
            } else {
                decoded.clear();
                codec.decode(input, &mut decoded);
                &decoded
            }
        };
        for title in titles.scan(bytes) {
            let _ = proxy.send_event(UserEvent::TabTitle(id, title));
        }
        parser.advance(&mut *term.lock(), bytes);
        if parser.sync_bytes_count() == 0 || parser.sync_bytes_count() < bytes.len() {
            notify(&proxy);
        }
    }
    let _ = proxy.send_event(UserEvent::PtyClosed(id));
}
