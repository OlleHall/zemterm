//! The terminals of the server: a PTY with its shell, and an emulator that keeps what the
//! terminal shows while no window does (see `src/screen.rs`).

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

use crate::lang::trf;
use crate::proto::{FromAgent, ProcInfo};
use crate::pty;
use crate::screen::{self, TitleScanner, Titles};
use crate::server::{Event, Out};

/// The connection that shows a terminal (its number on the server) and where its frames go.
pub type Shown = Option<(u64, Out)>;

type Input = mpsc::Sender<Vec<u8>>;

/// A terminal passed on by the server this one replaced: `master` was inherited, `picture`
/// is what it showed.
pub struct Saved {
    pub id: u32,
    pub pid: i32,
    pub master: RawFd,
    pub size: pty::WinSize,
    pub utf8: bool,
    pub exited: bool,
    pub picture: Vec<u8>,
}

pub struct Tab {
    pub master: OwnedFd,
    pub pid: i32,
    pub size: pty::WinSize,
    pub utf8: bool,
    input: Input,
    pub emu: Arc<Mutex<Emu>>,
    /// Dropping this stops the reader thread.
    cancel: Option<OwnedFd>,
    reader: Option<JoinHandle<()>>,
    /// What ran in it when last looked.
    pub info: ProcInfo,
    /// The shell ended (the tab goes once its output is read, or a moment later).
    pub exited: Option<std::time::Instant>,
}

/// What a tab is started with.
pub struct Start<'a> {
    pub id: u32,
    pub size: pty::WinSize,
    pub utf8: bool,
    pub cwd: &'a str,
    /// Empty for the user's login shell.
    pub argv: &'a [String],
    pub scrollback: usize,
    /// Shown above the shell's output.
    pub note: Option<String>,
}

impl Tab {
    /// Start a terminal: the login shell, or `argv`. Falls back to /bin/sh like zemterm does.
    /// `shown` gets `Opened` and everything the terminal prints from the start.
    pub fn spawn(s: Start<'_>, shown: Shown, events: &mpsc::Sender<Event>) -> io::Result<Tab> {
        // "~/dir" from a tab group means the home directory here.
        let cwd = (!s.cwd.is_empty()).then(|| pty::expand_home(s.cwd));
        let cwd = cwd.as_deref();
        let mut note = s.note.map(|n| format!("\x1b[2m{n}\x1b[0m\r\n")).unwrap_or_default();
        let spawned = match s.argv.split_first() {
            None => pty::spawn(&pty::default_shell(), &[], cwd, s.size, true),
            Some((program, args)) => pty::spawn(program, args, cwd, s.size, false),
        };
        let spawned = match spawned {
            Ok(sp) => sp,
            Err(e) => {
                let what = s.argv.first().cloned().unwrap_or_else(pty::default_shell);
                note.push_str(&trf!(
                    "zemterm-agent: could not start {what}: {e}; using /bin/sh\r\n",
                    "zemterm-agent: kunde inte starta {what}: {e}; använder /bin/sh\r\n"
                ));
                pty::spawn("/bin/sh", &[], cwd, s.size, false)?
            },
        };
        let pty::Spawned { master, child } = spawned;
        let pid = child.id() as i32;
        // Reaped with waitpid (see `wait`), which also works after a restart of the server.
        drop(child);
        pty::set_utf8(master.as_raw_fd(), s.utf8);
        let (input, emu) = Self::emulator(&master, s.size, s.scrollback)?;
        {
            let mut e = emu.lock().unwrap();
            e.feed(note.as_bytes());
            if let Some((_, out)) = &shown {
                out.send(FromAgent::Opened { id: s.id, pid });
                if !note.is_empty() {
                    out.send(FromAgent::Output { id: s.id, data: note.into_bytes() });
                }
            }
            e.set_shown(shown);
        }
        let mut tab = Tab { master, pid, size: s.size, utf8: s.utf8, input, emu, cancel: None, reader: None, info: ProcInfo::default(), exited: None };
        tab.start_reader(s.id, events)?;
        wait(pid, s.id, events.clone());
        Ok(tab)
    }

    /// A terminal of the server this one replaced (see `server::upgrade`).
    pub fn resume(s: &Saved, scrollback: usize, events: &mpsc::Sender<Event>) -> io::Result<Tab> {
        // SAFETY: the old server passed this descriptor on and nothing else owns it.
        let master = unsafe { OwnedFd::from_raw_fd(s.master) };
        set_cloexec(master.as_raw_fd(), true);
        let (input, emu) = Self::emulator(&master, s.size, scrollback)?;
        emu.lock().unwrap().feed(&s.picture);
        let exited = s.exited.then(std::time::Instant::now);
        let (pid, size, utf8) = (s.pid, s.size, s.utf8);
        let mut tab = Tab { master, pid, size, utf8, input, emu, cancel: None, reader: None, info: ProcInfo::default(), exited };
        tab.start_reader(s.id, events)?;
        wait(pid, s.id, events.clone());
        Ok(tab)
    }

    /// The writer thread of the terminal and its emulator.
    fn emulator(master: &OwnedFd, size: pty::WinSize, scrollback: usize) -> io::Result<(Input, Arc<Mutex<Emu>>)> {
        let (input, inputs) = mpsc::channel::<Vec<u8>>();
        let mut wfile = File::from(master.try_clone()?);
        thread::spawn(move || {
            for data in inputs {
                if wfile.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let emu = Arc::new(Mutex::new(Emu::new(size, scrollback, input.clone())));
        Ok((input, emu))
    }

    /// Read the terminal into the emulator and on to the connection that shows it.
    pub fn start_reader(&mut self, id: u32, events: &mpsc::Sender<Event>) -> io::Result<()> {
        let (cancel_rx, cancel_tx) = pty::cancel_pipe()?;
        let mut file = File::from(self.master.try_clone()?);
        let (emu, events) = (self.emu.clone(), events.clone());
        let reader = thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                match pty::poll2(file.as_raw_fd(), cancel_rx.as_raw_fd(), -1) {
                    pty::PollResult::Readable => {},
                    // Stopped by the server.
                    _ => return,
                }
                let n = match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let data = &buf[..n];
                let out = {
                    let mut e = emu.lock().unwrap();
                    e.feed(data);
                    e.shown.as_ref().map(|(_, out)| out.clone())
                };
                if let Some(out) = out {
                    out.send_output(id, data.to_vec());
                }
            }
            let _ = events.send(Event::Ended(id));
        });
        self.cancel = Some(cancel_tx);
        self.reader = Some(reader);
        Ok(())
    }

    /// Stop reading, so that everything read is in the emulator (before an upgrade).
    pub fn stop_reader(&mut self) {
        self.cancel = None;
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }

    pub fn shown_by(&self) -> Option<u64> {
        self.emu.lock().unwrap().shown.as_ref().map(|(c, _)| *c)
    }

    pub fn input(&self, data: Vec<u8>) {
        let _ = self.input.send(data);
    }

    pub fn resize(&mut self, size: pty::WinSize) {
        pty::set_size(self.master.as_raw_fd(), size);
        self.size = size;
        self.emu.lock().unwrap().resize(size);
    }

    pub fn set_utf8(&mut self, on: bool) {
        self.utf8 = on;
        pty::set_utf8(self.master.as_raw_fd(), on);
    }

    pub fn hang_up(&self) {
        pty::send_hangup(self.pid);
    }

    /// What runs in the terminal now.
    pub fn look(&self) -> ProcInfo {
        let fd = self.master.as_raw_fd();
        let fg = pty::foreground_pgrp(fd);
        let pid = fg.unwrap_or(self.pid);
        let cwd = |pid| pty::process_cwd(pid).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        ProcInfo {
            fg_pgrp: fg.unwrap_or(0),
            name: pty::process_name(pid).unwrap_or_default(),
            cwd: cwd(pid),
            shell_cwd: cwd(self.pid),
            root: pty::foreground_is_root(fd),
            cmdline: fg.and_then(pty::job_command).unwrap_or_default(),
        }
    }

    /// A program other than the shell runs in the foreground.
    pub fn busy(&self) -> bool {
        self.info.fg_pgrp > 0 && self.info.fg_pgrp != self.pid
    }
}

pub fn set_cloexec(fd: RawFd, on: bool) {
    // SAFETY: only changes the flags of a descriptor this process owns.
    unsafe {
        libc::fcntl(fd, libc::F_SETFD, if on { libc::FD_CLOEXEC } else { 0 });
    }
}

/// Report when the shell ends.
fn wait(pid: i32, id: u32, events: mpsc::Sender<Event>) {
    thread::spawn(move || {
        let code = loop {
            let mut status = 0;
            // SAFETY: waits for a child of this process.
            let r = unsafe { libc::waitpid(pid, &mut status, 0) };
            if r == pid {
                break libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status));
            }
            if r < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            // Reaped already (by the server before a restart).
            break None;
        };
        let _ = events.send(Event::Exited(id, code));
    });
}

#[derive(Clone, Copy)]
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

fn size(s: pty::WinSize) -> Size {
    Size((s.cols as usize).max(2), (s.rows as usize).max(1))
}

/// The emulator of a tab.
pub struct Emu {
    term: Term<Listener>,
    parser: Processor<StdSyncHandler>,
    scanner: TitleScanner,
    tab_title: Option<String>,
    window_title: Arc<Mutex<Option<String>>>,
    shown_flag: Arc<AtomicBool>,
    pub shown: Shown,
}

impl Emu {
    fn new(s: pty::WinSize, scrollback: usize, input: mpsc::Sender<Vec<u8>>) -> Emu {
        let window_title = Arc::new(Mutex::new(None));
        let shown_flag = Arc::new(AtomicBool::new(false));
        let listener = Listener { input, shown: shown_flag.clone(), title: window_title.clone() };
        Emu {
            term: Term::new(config(scrollback), &size(s), listener),
            parser: Processor::new(),
            scanner: TitleScanner::default(),
            tab_title: None,
            window_title,
            shown_flag,
            shown: None,
        }
    }

    pub fn feed(&mut self, data: &[u8]) {
        for t in self.scanner.scan(data) {
            let t = t.trim();
            self.tab_title = (!t.is_empty()).then(|| t.to_string());
        }
        self.parser.advance(&mut self.term, data);
    }

    pub fn set_shown(&mut self, shown: Shown) {
        self.shown_flag.store(shown.is_some(), Ordering::Release);
        self.shown = shown;
    }

    pub fn resize(&mut self, s: pty::WinSize) {
        let s = size(s);
        if (s.0, s.1) != (self.term.columns(), self.term.screen_lines()) {
            self.term.resize(s);
        }
    }

    pub fn set_scrollback(&mut self, lines: usize) {
        self.term.set_options(config(lines));
    }

    /// The bytes that show what the terminal shows (see `screen::snapshot`).
    pub fn snapshot(&mut self) -> Vec<u8> {
        if self.parser.sync_bytes_count() > 0 {
            self.parser.stop_sync(&mut self.term);
        }
        let titles = Titles { window: self.window_title.lock().unwrap().clone(), tab: self.tab_title.clone() };
        screen::snapshot(&mut self.term, &titles)
    }
}

fn config(scrollback: usize) -> Config {
    Config { scrolling_history: scrollback, default_cursor_style: screen::UNSET_CURSOR, ..Config::default() }
}

/// Answers questions of programs (cursor position and the like) while no window shows the
/// terminal; a window answers them itself. Keeps the title.
struct Listener {
    input: mpsc::Sender<Vec<u8>>,
    shown: Arc<AtomicBool>,
    title: Arc<Mutex<Option<String>>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::PtyWrite(text) if !self.shown.load(Ordering::Acquire) => {
                let _ = self.input.send(text.into_bytes());
            },
            TermEvent::Title(t) => *self.title.lock().unwrap() = Some(t),
            TermEvent::ResetTitle => *self.title.lock().unwrap() = None,
            _ => {},
        }
    }
}
