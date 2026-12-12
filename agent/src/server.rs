//! The server: one per user and host. It keeps the terminals, and the windows they belong to,
//! while connections come and go. Everything is decided in one thread (`Server::run`) from
//! the events of the connections, the terminals and a clock; terminal output goes straight
//! from the terminal's thread to the connection that shows it.
//!
//! A window belongs to the connection that shows it, or to nobody once it was closed or its
//! connection ended; a new connection gets those back. A connection that does not answer
//! when another one comes is taken to be gone (a computer that died keeps its connection on
//! the server open for a long time).
//!
//! The windows are also written to a file, so that the tabs open again (with new shells in
//! the same directories) after the machine was restarted. A newer agent that connects takes
//! over without the terminals noticing (see `upgrade`).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::lang::{self, tr, trf};
use crate::proto::{self, AttachHello, Dec, Enc, FromAgent, HostWindow, Owner, ProcInfo, TabMeta, ToAgent, WindowMeta};
use crate::terms::{self, Saved, Start, Tab};
use crate::{Paths, inbox, pty, queue, scope};

/// How often the processes of the terminals are looked at.
const TICK: Duration = Duration::from_millis(300);
/// How long a connection has to answer when another one comes.
const PING_WAIT: Duration = Duration::from_secs(3);
/// A connection this far behind with terminal output slows the terminals down...
const BEHIND: usize = 4 << 20;
/// ...and is dropped when it stays behind this long, so that they do not stop.
const GIVE_UP: Duration = Duration::from_secs(20);
/// The output of a shell that ended is still passed on for this long.
const EXIT_GRACE: Duration = Duration::from_secs(3);
/// With no terminals and no connections the server ends after this.
const IDLE: Duration = Duration::from_secs(5);
/// Version of the file written for `--resume`.
const RESUME_FORMAT: u32 = 2;
/// First line of the layout file.
const LAYOUT_HEADER: &str = "zemterm-layout 3";

pub enum Event {
    Connected {
        client: u64,
        out: Out,
        auth_sock: String,
    },
    Msg(u64, ToAgent),
    Disconnected(u64),
    /// The terminal has no more output.
    Ended(u32),
    /// Its shell ended.
    Exited(u32, Option<i32>),
    Tick,
    /// A newer agent connected: run that instead.
    Upgrade(String),
}

/// Frames for a connection. Terminal output waits while the connection is far behind.
#[derive(Clone)]
pub struct Out {
    tx: queue::Sender,
    dead: Arc<AtomicBool>,
    stream: Arc<UnixStream>,
}

impl Out {
    fn new(stream: UnixStream) -> io::Result<Out> {
        let (tx, rx) = queue::channel(queue::LINK_LIMIT);
        let writer = stream.try_clone()?;
        let out = Out { tx, dead: Arc::default(), stream: Arc::new(stream) };
        let (dead, stream) = (out.dead.clone(), out.stream.clone());
        thread::spawn(move || {
            let mut w = BufWriter::with_capacity(1 << 16, writer);
            for frame in rx.iter() {
                let mut ok = w.write_all(frame.bytes()).is_ok();
                // Send what is waiting in one go.
                while ok {
                    match rx.try_recv() {
                        Ok(f) => {
                            ok = w.write_all(f.bytes()).is_ok();
                        },
                        Err(_) => break,
                    }
                }
                ok = ok && w.flush().is_ok();
                if !ok {
                    dead.store(true, Ordering::Release);
                    let _ = stream.shutdown(Shutdown::Both);
                    break;
                }
            }
        });
        Ok(out)
    }

    pub fn send(&self, msg: FromAgent) {
        if self.dead.load(Ordering::Acquire) {
            return;
        }
        if !self.tx.try_send(msg.encode()) {
            // Dropping part of a terminal stream would desynchronize the client.
            self.kick();
        }
    }

    /// Terminal output: waits while the connection is far behind, and drops the connection
    /// when it stays so.
    pub fn send_output(&self, id: u32, data: Vec<u8>) {
        let start = Instant::now();
        while self.tx.queued() > BEHIND {
            if self.dead.load(Ordering::Acquire) {
                return;
            }
            if start.elapsed() > GIVE_UP {
                eprintln!(
                    "{}",
                    tr!(
                        "zemterm-agent: the connection cannot keep up, disconnecting it",
                        "zemterm-agent: anslutningen hänger inte med, kopplar ner den",
                    )
                );
                self.kick();
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.send(FromAgent::Output { id, data, utf8: true });
    }

    /// End the connection (its thread then reports it gone).
    fn kick(&self) {
        self.dead.store(true, Ordering::Release);
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

pub fn run(resume: Option<RawFd>) {
    let paths = match Paths::new() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("zemterm-agent: {e}");
            return;
        },
    };
    let (saved, lock, listener) = match resume {
        Some(fd) => match read_resume(fd) {
            Ok(s) => {
                // SAFETY: the old server passed these on; nothing else owns them.
                let (lock, listener) = unsafe { (File::from_raw_fd(s.lock), UnixListener::from_raw_fd(s.listen)) };
                terms::set_cloexec(lock.as_raw_fd(), true);
                terms::set_cloexec(listener.as_raw_fd(), true);
                (Some(s), lock, listener)
            },
            Err(e) => {
                eprintln!(
                    "{}",
                    trf!(
                        "zemterm-agent: could not take over from the previous server: {e}",
                        "zemterm-agent: kunde inte ta över efter förra servern: {e}",
                    )
                );
                std::process::exit(1);
            },
        },
        None => match listen(&paths) {
            Ok((lock, listener)) => (None, lock, listener),
            Err(e) => {
                eprintln!("zemterm-agent: {e}");
                return;
            },
        },
    };
    let _ = std::env::set_current_dir(crate::home());
    let _ = std::fs::write(paths.path("pid"), format!("{}\n", std::process::id()));
    keep_ssh_agent(&paths);
    eprintln!(
        "{}",
        trf!(
            "zemterm-agent {}: server started (pid {})",
            "zemterm-agent {}: server startad (pid {})",
            proto::VERSION,
            std::process::id(),
        )
    );
    log_signals();
    // Before the terminals start, so that they follow.
    let me = std::process::id();
    if scope::in_login(me) {
        match scope::leave_login(me) {
            Ok(unit) => eprintln!("{}", trf!("zemterm-agent: moved to {unit}", "zemterm-agent: flyttade till {unit}")),
            Err(e) => eprintln!(
                "{}",
                trf!(
                    "zemterm-agent: could not leave the login's cgroup ({e}); the tabs die with the ssh connection \
                     if logind has KillUserProcesses=yes",
                    "zemterm-agent: kunde inte lämna inloggningens cgroup ({e}); flikarna dör med ssh-anslutningen \
                     om logind har KillUserProcesses=yes"
                )
            ),
        }
    }

    inbox::start_cleanup();
    let (tx, rx) = mpsc::sync_channel(128);
    let mut server = Server {
        lock_fd: lock.as_raw_fd(),
        listen_fd: listener.as_raw_fd(),
        _lock: lock,
        paths,
        events: tx.clone(),
        tabs: HashMap::new(),
        windows: Vec::new(),
        clients: HashMap::new(),
        scrollback: 10_000,
        rounds: Vec::new(),
        next_ping: 0,
        changed: false,
        unsaved: false,
        saved_at: Instant::now(),
        idle_since: None,
    };
    match saved {
        Some(s) => server.resume(s),
        None => server.restore_layout(),
    }
    {
        let tx = tx.clone();
        thread::spawn(move || accept(listener, tx));
    }
    {
        let tx = tx.clone();
        thread::spawn(move || {
            while tx.send(Event::Tick).is_ok() {
                thread::sleep(TICK);
            }
        });
    }
    server.run(rx);
}

/// Say in the log when the server is ended by a signal (it is otherwise silent about it).
/// SIGHUP, which a detached server should never get, does not end it.
fn log_signals() {
    extern "C" fn on_signal(sig: libc::c_int) {
        // Reading the language is a plain atomic load.
        let msg: &[u8] = match (sig == libc::SIGHUP, lang::swedish()) {
            (true, false) => b"zemterm-agent: got SIGHUP, ignoring it\n",
            (true, true) => b"zemterm-agent: fick SIGHUP, struntar i den\n",
            (false, false) => b"zemterm-agent: ended by a signal (SIGTERM)\n",
            (false, true) => b"zemterm-agent: avslutas av en signal (SIGTERM)\n",
        };
        // SAFETY: write, signal and raise are async-signal-safe.
        unsafe {
            libc::write(2, msg.as_ptr().cast(), msg.len());
            if sig != libc::SIGHUP {
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
        }
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: installs a handler that only uses async-signal-safe calls; programs started
    // later get the default action back when they exec.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGHUP, handler);
    }
}

/// Take the lock (one server per user and host) and listen on the socket.
fn listen(paths: &Paths) -> Result<(File, UnixListener), String> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.path("lock"))
        .map_err(|e| format!("{}: {e}", paths.path("lock").display()))?;
    // SAFETY: flock on a descriptor this process owns.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(tr!("another server is already running", "en annan server kör redan").into());
    }
    // By the relative name: the full path may be too long for a socket address.
    std::env::set_current_dir(&paths.dir).map_err(|e| e.to_string())?;
    let name = paths.name("sock");
    let _ = std::fs::remove_file(&name);
    let listener = UnixListener::bind(&name).map_err(|e| format!("{}: {e}", paths.path("sock").display()))?;
    let _ = std::fs::set_permissions(&name, std::fs::Permissions::from_mode(0o600));
    Ok((lock, listener))
}

/// Programs in the terminals reach the ssh agent of the latest connection that forwards one
/// through a link that stays put (the socket of a connection goes with it).
fn keep_ssh_agent(paths: &Paths) {
    let link = paths.path("ssh-agent");
    if let Some(sock) = std::env::var_os("SSH_AUTH_SOCK")
        && !sock.is_empty()
        && Path::new(&sock) != link
        && point_link(&link, Path::new(&sock)).is_ok()
    {
        // SAFETY: no other threads run yet.
        unsafe { std::env::set_var("SSH_AUTH_SOCK", &link) };
    }
}

fn point_link(link: &Path, to: &Path) -> io::Result<()> {
    let tmp = link.with_extension("ssh-agent-new");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(to, &tmp)?;
    std::fs::rename(&tmp, link)
}

fn accept(listener: UnixListener, events: mpsc::SyncSender<Event>) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    for conn in listener.incoming() {
        let Ok(stream) = conn else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        // Only this user (the socket is private too).
        // SAFETY: getuid can not fail.
        if peer_uid(&stream) != Some(unsafe { libc::getuid() }) {
            continue;
        }
        let client = NEXT.fetch_add(1, Ordering::Relaxed);
        let events = events.clone();
        thread::spawn(move || connection(client, stream, events));
    }
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    // SAFETY: getsockopt fills a ucred of the given size.
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let r = libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        );
        (r == 0).then_some(cred.uid)
    }
}

/// Upgrades that failed, so that the same agent is not tried again and again.
static FAILED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// When this agent was built (see `build.rs`): a later one replaces the server, never an
/// earlier one (a computer with an older zemterm connects to the newer server).
pub const BUILD: u64 = match u64::from_str_radix(env!("ZEMTERM_AGENT_BUILD"), 10) {
    Ok(n) => n,
    Err(_) => 0,
};

/// The connecting agent is newer: the server becomes it.
fn should_upgrade(hello: &AttachHello) -> bool {
    (hello.version, hello.build) > (proto::VERSION, BUILD)
        && Path::new(&hello.exe).is_file()
        && !FAILED.lock().unwrap().contains(&hello.exe)
}

/// One connection: the attach handshake, then frames to the server thread.
fn connection(client: u64, mut stream: UnixStream, events: mpsc::SyncSender<Event>) {
    let Ok(read) = stream.try_clone() else { return };
    let mut reader = BufReader::with_capacity(1 << 16, read);
    let Some(hello) = proto::read_frame(&mut reader).ok().flatten().and_then(|b| AttachHello::decode(&b)) else {
        return;
    };
    if !hello.lang.is_empty() {
        lang::set_code(&hello.lang);
    }
    if should_upgrade(&hello) {
        let _ = writeln!(stream, "{}", proto::ATTACH_UPGRADE);
        let _ = events.send(Event::Upgrade(hello.exe));
        return;
    }
    if writeln!(stream, "{}\n{} {}", proto::ATTACH_OK, proto::GREETING, proto::VERSION).is_err() {
        return;
    }
    let Ok(out) = Out::new(stream) else { return };
    if events.send(Event::Connected { client, out, auth_sock: hello.auth_sock }).is_err() {
        return;
    }
    loop {
        let body = match proto::read_frame(&mut reader) {
            Ok(Some(b)) => b,
            Ok(None) => break,
            Err(e) => {
                eprintln!("zemterm-agent: {e}");
                break;
            },
        };
        let Some(msg) = ToAgent::decode(&body) else {
            eprintln!("{}", tr!("zemterm-agent: unknown message", "zemterm-agent: okänt meddelande"));
            continue;
        };
        if events.send(Event::Msg(client, msg)).is_err() {
            return;
        }
    }
    let _ = events.send(Event::Disconnected(client));
}

struct Client {
    out: Out,
    /// Name of the computer, once it said `Hello`.
    name: Option<String>,
}

struct Win {
    owner: Option<u64>,
    meta: WindowMeta,
}

/// A new connection waits for the others to show that they are still there.
struct PingRound {
    new: u64,
    n: u32,
    waiting: Vec<u64>,
    deadline: Instant,
}

struct Server {
    paths: Paths,
    events: mpsc::SyncSender<Event>,
    _lock: File,
    lock_fd: RawFd,
    listen_fd: RawFd,
    tabs: HashMap<u32, Tab>,
    windows: Vec<Win>,
    clients: HashMap<u64, Client>,
    scrollback: usize,
    rounds: Vec<PingRound>,
    next_ping: u32,
    /// The windows changed: tell the connections.
    changed: bool,
    /// Something the layout file holds changed.
    unsaved: bool,
    saved_at: Instant,
    idle_since: Option<Instant>,
}

impl Server {
    fn run(&mut self, events: mpsc::Receiver<Event>) {
        for ev in events {
            match ev {
                Event::Connected { client, out, auth_sock } => self.connected(client, out, &auth_sock),
                Event::Msg(client, msg) => self.message(client, msg),
                Event::Disconnected(client) => self.drop_client(client),
                Event::Ended(id) => {
                    if let Some(tab) = self.tabs.get(&id) {
                        self.tell(tab, FromAgent::Closed { id });
                        if tab.exited.is_some() {
                            self.remove_tab(id);
                        }
                    }
                },
                Event::Exited(id, code) => {
                    if let Some(tab) = self.tabs.get_mut(&id) {
                        tab.exited = Some(Instant::now());
                        let tab = &self.tabs[&id];
                        self.tell(tab, FromAgent::Exited { id, code, error: String::new() });
                        // Gone from the windows at once; its last output still goes out.
                        self.forget_in_windows(id);
                    }
                },
                Event::Tick => self.tick(),
                Event::Upgrade(exe) => self.upgrade(exe),
            }
            if self.changed {
                self.changed = false;
                let clients: Vec<u64> =
                    self.clients.iter().filter(|(_, c)| c.name.is_some()).map(|(id, _)| *id).collect();
                // A connection still waiting for its first state gets it when the others answered.
                for c in clients {
                    if !self.rounds.iter().any(|r| r.new == c) {
                        self.send_state(c);
                    }
                }
            }
        }
    }

    /// Send to the connection that shows the tab.
    fn tell(&self, tab: &Tab, msg: FromAgent) {
        if let Some((_, out)) = &tab.emu.lock().unwrap().shown {
            out.send(msg);
        }
    }

    fn out(&self, client: u64) -> Option<Out> {
        self.clients.get(&client).map(|c| c.out.clone())
    }

    fn connected(&mut self, client: u64, out: Out, auth_sock: &str) {
        out.send(FromAgent::Hello {
            version: proto::VERSION,
            user: crate::user_name(),
            host: crate::host_name(),
            home: crate::home(),
        });
        self.clients.insert(client, Client { out, name: None });
        let link = self.paths.path("ssh-agent");
        if !auth_sock.is_empty() && std::env::var_os("SSH_AUTH_SOCK").is_some_and(|s| Path::new(&s) == link) {
            let _ = point_link(&link, Path::new(auth_sock));
        }
    }

    fn message(&mut self, client: u64, msg: ToAgent) {
        let Some(out) = self.out(client) else { return };
        // Only the connection that shows a terminal changes it.
        let owns = |s: &Self, id: u32| s.tabs.get(&id).is_some_and(|t| t.shown_by() == Some(client));
        match msg {
            ToAgent::Hello { name, scrollback } => self.hello(client, name, scrollback as usize),
            ToAgent::Pong { n } => {
                for r in &mut self.rounds {
                    if r.n == n {
                        r.waiting.retain(|&c| c != client);
                    }
                }
                self.finish_rounds();
            },
            ToAgent::Open { id, cols, rows, cell_w, cell_h, encoding, cwd, argv } => {
                let size = pty::WinSize { cols, rows, cell_width: cell_w, cell_height: cell_h };
                self.open(client, &out, id, size, encoding, &cwd, &argv, None);
            },
            ToAgent::Attach { id, cols, rows, cell_w, cell_h, encoding, cwd } => {
                let size = pty::WinSize { cols, rows, cell_width: cell_w, cell_height: cell_h };
                if self.tabs.contains_key(&id) {
                    self.attach(client, &out, id, size, encoding);
                } else {
                    self.open(client, &out, id, size, encoding, &cwd, &[], None);
                }
            },
            ToAgent::Detach { id } => {
                if owns(self, id) {
                    self.tabs[&id].emu.lock().unwrap().set_shown(None);
                }
            },
            ToAgent::Input { id, data } => {
                if owns(self, id) && !self.tabs[&id].input(data) {
                    // Do not accept later keystrokes after losing part of a command.
                    out.kick();
                }
            },
            ToAgent::Resize { id, cols, rows, cell_w, cell_h } => {
                if owns(self, id) {
                    let size = pty::WinSize { cols, rows, cell_width: cell_w, cell_height: cell_h };
                    self.tabs.get_mut(&id).unwrap().resize(size);
                }
            },
            ToAgent::Encoding { id, name } => {
                if owns(self, id) {
                    self.tabs.get_mut(&id).unwrap().set_encoding(name);
                    self.unsaved = true;
                }
            },
            ToAgent::Close { id } => {
                // A failed Open or late Close must never kill a detached terminal.
                if owns(self, id) {
                    // A shell that ended was reaped, and its pid may be someone else's now.
                    if self.tabs[&id].exited.is_none() {
                        self.tabs[&id].hang_up();
                    }
                    self.remove_tab(id);
                }
            },
            ToAgent::Layout { windows } => self.layout(client, windows),
            ToAgent::Run { req, timeout_ms, argv } => {
                thread::spawn(move || {
                    let (code, stdout, stderr) = run_command(&argv, Duration::from_millis(timeout_ms as u64));
                    out.send(FromAgent::RunDone { req, code, stdout, stderr });
                });
            },
            ToAgent::Save { req, name, data } => {
                thread::spawn(move || {
                    let msg = match inbox::save(&name, &data) {
                        Ok(path) => {
                            FromAgent::Saved { req, path: path.to_string_lossy().into_owned(), error: String::new() }
                        },
                        Err(e) => FromAgent::Saved { req, path: String::new(), error: e.to_string() },
                    };
                    out.send(msg);
                });
            },
        }
    }

    /// The connection said who it is: it gets the windows once the others showed that they
    /// are still there (or did not answer and were dropped).
    fn hello(&mut self, client: u64, name: String, scrollback: usize) {
        let Some(c) = self.clients.get_mut(&client) else { return };
        c.name = Some(name);
        if scrollback > 0 && scrollback != self.scrollback {
            self.scrollback = scrollback;
            for tab in self.tabs.values() {
                tab.emu.lock().unwrap().set_scrollback(scrollback);
            }
        }
        let others: Vec<u64> = self.clients.keys().copied().filter(|&c| c != client).collect();
        if others.is_empty() {
            self.send_state(client);
            return;
        }
        self.next_ping += 1;
        let n = self.next_ping;
        for o in &others {
            self.clients[o].out.send(FromAgent::Ping { n });
        }
        self.rounds.push(PingRound { new: client, n, waiting: others, deadline: Instant::now() + PING_WAIT });
    }

    fn finish_rounds(&mut self) {
        let now = Instant::now();
        let (done, waiting): (Vec<PingRound>, Vec<PingRound>) =
            std::mem::take(&mut self.rounds).into_iter().partition(|r| r.waiting.is_empty() || now >= r.deadline);
        self.rounds = waiting;
        for r in done {
            for gone in r.waiting {
                if let Some(c) = self.clients.get(&gone) {
                    let name = c.name.as_deref().unwrap_or(tr!("a connection", "en anslutning"));
                    eprintln!(
                        "{}",
                        trf!(
                            "zemterm-agent: {name} does not answer, disconnecting",
                            "zemterm-agent: {name} svarar inte, kopplar ner",
                        )
                    );
                    c.out.kick();
                }
                self.drop_client(gone);
            }
            if self.clients.contains_key(&r.new) {
                self.send_state(r.new);
            }
        }
    }

    fn send_state(&self, client: u64) {
        let Some(c) = self.clients.get(&client) else { return };
        let windows = self
            .windows
            .iter()
            .map(|w| HostWindow {
                owner: match w.owner {
                    Some(o) if o == client => Owner::Here,
                    Some(o) => Owner::Elsewhere(self.clients.get(&o).and_then(|c| c.name.clone()).unwrap_or_default()),
                    None => Owner::Nobody,
                },
                layout: w.meta.clone(),
                titles: w.meta.tabs.iter().map(|t| self.title(t)).collect(),
            })
            .collect();
        c.out.send(FromAgent::State { windows });
    }

    /// What a tab is called in menus: its name, or "directory : program".
    fn title(&self, meta: &TabMeta) -> String {
        if !meta.custom.is_empty() {
            return meta.custom.clone();
        }
        if !meta.group.is_empty() {
            return meta.group.clone();
        }
        let Some(tab) = self.tabs.get(&meta.id) else { return String::new() };
        let home = crate::home();
        let dir = match tab.info.cwd.as_str() {
            "" => String::new(),
            d if d == home => "~".into(),
            d => Path::new(d).file_name().map_or(d.to_string(), |n| n.to_string_lossy().into_owned()),
        };
        if tab.busy() && !tab.info.name.is_empty() { format!("{dir} : {}", tab.info.name) } else { dir }
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        client: u64,
        out: &Out,
        id: u32,
        size: pty::WinSize,
        encoding: String,
        cwd: &str,
        argv: &[String],
        note: Option<String>,
    ) {
        if self.tabs.contains_key(&id) {
            let error = tr!("the terminal already exists", "terminalen finns redan").into();
            out.send(FromAgent::Exited { id, code: None, error });
            out.send(FromAgent::Closed { id });
            return;
        }
        let start = Start { id, size, encoding, cwd, argv, scrollback: self.scrollback, note };
        match Tab::spawn(start, Some((client, out.clone())), &self.events) {
            Ok(tab) => {
                self.tabs.insert(id, tab);
                // Its own window until the connection tells where it is.
                let meta = WindowMeta { tabs: vec![TabMeta { id, ..TabMeta::default() }], active: 0 };
                self.windows.push(Win { owner: Some(client), meta });
                self.changed = true;
                self.unsaved = true;
            },
            Err(e) => {
                out.send(FromAgent::Exited { id, code: None, error: e.to_string() });
                out.send(FromAgent::Closed { id });
            },
        }
    }

    /// Show terminal `id` on `client`: the picture of it, then its output.
    fn attach(&mut self, client: u64, out: &Out, id: u32, size: pty::WinSize, encoding: String) {
        let by = self.clients.get(&client).and_then(|c| c.name.clone()).unwrap_or_default();
        let tab = self.tabs.get_mut(&id).unwrap();
        // Old agents only knew the IUTF8 flag. Adopt the requested encoding for
        // their legacy tabs, otherwise keep the decoder and any incomplete character.
        if tab.encoding.is_empty() || encoding.is_empty() {
            tab.set_encoding(encoding);
            self.unsaved = true;
        }
        tab.resize(size);
        let mut emu = tab.emu.lock().unwrap();
        if let Some((old, old_out)) = emu.shown.take()
            && old != client
        {
            old_out.send(FromAgent::Taken { id, by });
        }
        let picture = emu.snapshot();
        out.send(FromAgent::Opened { id, pid: tab.pid, encoding: tab.encoding.clone() });
        // In parts: a long scrollback must not make a frame too large.
        for part in picture.chunks(1 << 20) {
            out.send_output(id, part.to_vec());
        }
        emu.set_shown(Some((client, out.clone())));
        drop(emu);
        if tab.info != ProcInfo::default() {
            out.send(FromAgent::Info { id, info: tab.info.clone() });
        }
        self.changed = true;
    }

    /// The windows `client` shows now. Tabs it does not show any more stay where they were,
    /// in windows nobody shows.
    fn layout(&mut self, client: u64, windows: Vec<WindowMeta>) {
        let mine = |id: u32| self.tabs.get(&id).is_some_and(|t| t.shown_by() == Some(client));
        let mut new: Vec<WindowMeta> = windows
            .into_iter()
            .map(|mut w| {
                w.tabs.retain(|t| mine(t.id));
                w
            })
            .filter(|w| !w.tabs.is_empty())
            .collect();
        let mut seen = HashSet::new();
        for w in &mut new {
            w.tabs.retain(|t| seen.insert(t.id));
        }
        for w in &mut self.windows {
            w.meta.tabs.retain(|t| !seen.contains(&t.id));
            if w.owner == Some(client) {
                w.owner = None;
            }
        }
        self.windows.retain(|w| !w.meta.tabs.is_empty());
        self.windows
            .extend(new.into_iter().filter(|w| !w.tabs.is_empty()).map(|meta| Win { owner: Some(client), meta }));
        self.fix_active();
        self.changed = true;
        self.unsaved = true;
    }

    fn fix_active(&mut self) {
        for w in &mut self.windows {
            w.meta.active = w.meta.active.min(w.meta.tabs.len().saturating_sub(1) as u32);
        }
    }

    fn drop_client(&mut self, client: u64) {
        if self.clients.remove(&client).is_none() {
            return;
        }
        for tab in self.tabs.values() {
            let mut emu = tab.emu.lock().unwrap();
            if emu.shown.as_ref().is_some_and(|(c, _)| *c == client) {
                emu.set_shown(None);
            }
        }
        for w in &mut self.windows {
            if w.owner == Some(client) {
                w.owner = None;
            }
        }
        self.rounds.retain(|r| r.new != client);
        for r in &mut self.rounds {
            r.waiting.retain(|&c| c != client);
        }
        self.finish_rounds();
        self.changed = true;
    }

    fn forget_in_windows(&mut self, id: u32) {
        for w in &mut self.windows {
            w.meta.tabs.retain(|t| t.id != id);
        }
        self.windows.retain(|w| !w.meta.tabs.is_empty());
        self.fix_active();
        self.changed = true;
        self.unsaved = true;
    }

    fn remove_tab(&mut self, id: u32) {
        // Dropping it stops its reader thread.
        self.tabs.remove(&id);
        self.forget_in_windows(id);
    }

    fn tick(&mut self) {
        self.finish_rounds();
        let now = Instant::now();
        let gone: Vec<u32> = self
            .tabs
            .iter()
            .filter(|(_, t)| t.exited.is_some_and(|at| now - at > EXIT_GRACE))
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.remove_tab(id);
        }
        for (id, tab) in &mut self.tabs {
            if tab.exited.is_some() {
                continue;
            }
            let info = tab.look();
            // Nothing to tell once the shell is gone.
            if info == tab.info || info == ProcInfo::default() {
                continue;
            }
            if (&info.shell_cwd, &info.cmdline, info.fg_pgrp)
                != (&tab.info.shell_cwd, &tab.info.cmdline, tab.info.fg_pgrp)
            {
                self.unsaved = true;
                self.changed = true;
            }
            tab.info = info.clone();
            if let Some((_, out)) = &tab.emu.lock().unwrap().shown {
                out.send(FromAgent::Info { id: *id, info });
            }
        }
        if self.unsaved_due(now) {
            self.save_layout();
        }
        if self.tabs.is_empty() && self.clients.is_empty() {
            let since = *self.idle_since.get_or_insert(now);
            if now - since > IDLE {
                self.shut_down();
            }
        } else {
            self.idle_since = None;
        }
    }

    fn unsaved_due(&self, now: Instant) -> bool {
        self.unsaved && now - self.saved_at > Duration::from_secs(2)
    }

    /// Nothing left to keep: remove the files and end.
    fn shut_down(&mut self) -> ! {
        for ext in ["sock", "pid", "layout", "ssh-agent"] {
            let _ = std::fs::remove_file(self.paths.path(ext));
        }
        eprintln!(
            "{}",
            tr!(
                "zemterm-agent: no terminals left, the server exits",
                "zemterm-agent: inga terminaler kvar, servern avslutas",
            )
        );
        std::process::exit(0);
    }

    /// The windows and what runs in their tabs, for `restore_layout` after a restart.
    fn save_layout(&mut self) {
        self.unsaved = false;
        self.saved_at = Instant::now();
        let path = self.paths.path("layout");
        if self.windows.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let field = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        let mut text = format!("{LAYOUT_HEADER}\n");
        for w in &self.windows {
            text.push_str(&format!("window\t{}\n", w.meta.active));
            for t in &w.meta.tabs {
                let Some(tab) = self.tabs.get(&t.id) else { continue };
                let cmd = if tab.busy() { pty::shell_join(&tab.info.cmdline) } else { String::new() };
                text.push_str(&format!(
                    "tab\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    t.id,
                    field(&tab.info.shell_cwd),
                    field(&t.custom),
                    field(&t.group),
                    field(&cmd),
                    field(&tab.encoding)
                ));
            }
        }
        let tmp = path.with_extension("layout-new");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// After the machine was restarted (or the server killed) the tabs of the layout file open
    /// again, with new shells in the same directories, in windows nobody shows yet. They keep
    /// their numbers, so that windows that lost the connection get them back.
    fn restore_layout(&mut self) {
        let Ok(text) = std::fs::read_to_string(self.paths.path("layout")) else { return };
        let mut lines = text.lines();
        if !matches!(lines.next(), Some(LAYOUT_HEADER | "zemterm-layout 2")) {
            return;
        }
        let size = pty::WinSize { cols: 80, rows: 24, cell_width: 0, cell_height: 0 };
        for line in lines {
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.as_slice() {
                ["window", active] => self.windows.push(Win {
                    owner: None,
                    meta: WindowMeta { tabs: Vec::new(), active: active.parse().unwrap_or(0) },
                }),
                ["tab", id, cwd, custom, group, cmd, rest @ ..] => {
                    // Layout 2 had no encoding. In that case the first client
                    // to attach supplies it from its profile.
                    let encoding = rest.first().copied().unwrap_or_default();
                    let Some(w) = self.windows.last_mut() else { continue };
                    let Ok(id) = id.parse::<u32>() else { continue };
                    if self.tabs.contains_key(&id) {
                        continue;
                    }
                    let host = crate::host_name();
                    let note = match (cmd.is_empty(), lang::swedish()) {
                        (true, false) => format!("[The tab was opened again after a restart of {host}]"),
                        (true, true) => format!("[Fliken öppnades igen efter en omstart på {host}]"),
                        (false, false) => {
                            format!("[The tab was opened again after a restart of {host}; it was running: {cmd}]")
                        },
                        (false, true) => format!("[Fliken öppnades igen efter en omstart på {host}; den körde: {cmd}]"),
                    };
                    let start = Start {
                        id,
                        size,
                        encoding: encoding.into(),
                        cwd,
                        argv: &[],
                        scrollback: self.scrollback,
                        note: Some(note),
                    };
                    match Tab::spawn(start, None, &self.events) {
                        Ok(tab) => {
                            self.tabs.insert(id, tab);
                            w.meta.tabs.push(TabMeta { id, custom: custom.to_string(), group: group.to_string() });
                        },
                        Err(e) => eprintln!(
                            "{}",
                            trf!(
                                "zemterm-agent: could not open the tab in {cwd}: {e}",
                                "zemterm-agent: kunde inte öppna fliken i {cwd}: {e}",
                            )
                        ),
                    }
                },
                _ => {},
            }
        }
        self.windows.retain(|w| !w.meta.tabs.is_empty());
        self.fix_active();
        if !self.tabs.is_empty() {
            let tabs = lang::tabs(self.tabs.len());
            eprintln!(
                "{}",
                trf!(
                    "zemterm-agent: opened {tabs} again after a restart",
                    "zemterm-agent: öppnade {tabs} igen efter omstart",
                )
            );
        }
    }

    /// Become the agent at `exe`, keeping the terminals: their state goes to a file whose
    /// descriptor is passed on with the terminals', the socket's and the lock's (see `resume`).
    fn upgrade(&mut self, exe: String) {
        if FAILED.lock().unwrap().contains(&exe) {
            return;
        }
        eprintln!("{}", trf!("zemterm-agent: switching to {exe}", "zemterm-agent: byter till {exe}"));
        for (_, c) in self.clients.drain() {
            c.out.kick();
        }
        self.rounds.clear();
        for tab in self.tabs.values_mut() {
            tab.emu.lock().unwrap().set_shown(None);
            tab.stop_reader();
        }
        let err = match self.write_resume() {
            Ok((file, fds)) => {
                for &fd in &fds {
                    terms::set_cloexec(fd, false);
                }
                let err = Command::new(&exe).arg("--resume").arg(file.as_raw_fd().to_string()).exec();
                for &fd in &fds {
                    terms::set_cloexec(fd, true);
                }
                err
            },
            Err(e) => e,
        };
        // Still here: carry on as before.
        eprintln!(
            "{}",
            trf!("zemterm-agent: could not switch to {exe}: {err}", "zemterm-agent: kunde inte byta till {exe}: {err}",)
        );
        FAILED.lock().unwrap().push(exe);
        let events = self.events.clone();
        for (id, tab) in &mut self.tabs {
            if let Err(e) = tab.start_reader(*id, &events) {
                eprintln!("zemterm-agent: {e}");
            }
        }
        self.changed = true;
    }

    /// The state for `--resume`, in an unlinked file; with the descriptors to pass on.
    fn write_resume(&self) -> io::Result<(File, Vec<RawFd>)> {
        let mut fds = vec![self.lock_fd, self.listen_fd];
        let mut e = Enc::new(1).u32(RESUME_FORMAT).i32(self.lock_fd).i32(self.listen_fd).u32(self.scrollback as u32);
        let metas: Vec<WindowMeta> = self.windows.iter().map(|w| w.meta.clone()).collect();
        e = e.windows(&metas).u32(self.tabs.len() as u32);
        for (id, tab) in &self.tabs {
            let picture = tab.emu.lock().unwrap().snapshot();
            let fd = tab.master.as_raw_fd();
            fds.push(fd);
            e = e
                .u32(*id)
                .i32(tab.pid)
                .i32(fd)
                .u16(tab.size.cols)
                .u16(tab.size.rows)
                .u16(tab.size.cell_width)
                .u16(tab.size.cell_height)
                .str(&tab.encoding)
                .u8(tab.exited.is_some() as u8)
                .bytes(&picture);
        }
        let path = self.paths.dir.join(format!(".resume-{}", std::process::id()));
        std::fs::write(&path, e.finish())?;
        let file = File::open(&path);
        let _ = std::fs::remove_file(&path);
        let file = file?;
        fds.push(file.as_raw_fd());
        Ok((file, fds))
    }

    /// Take over the terminals of the server this one replaced.
    fn resume(&mut self, s: Resume) {
        self.scrollback = s.scrollback;
        let events = self.events.clone();
        for t in s.tabs {
            match Tab::resume(&t, self.scrollback, &events) {
                Ok(tab) => {
                    self.tabs.insert(t.id, tab);
                },
                Err(e) => eprintln!(
                    "{}",
                    trf!(
                        "zemterm-agent: could not take over terminal {}: {e}",
                        "zemterm-agent: kunde inte ta över terminal {}: {e}",
                        t.id,
                    )
                ),
            }
        }
        self.windows = s.windows.into_iter().map(|meta| Win { owner: None, meta }).collect();
        for w in &mut self.windows {
            w.meta.tabs.retain(|t| self.tabs.contains_key(&t.id));
        }
        self.windows.retain(|w| !w.meta.tabs.is_empty());
        self.fix_active();
        eprintln!(
            "{}",
            trf!("zemterm-agent: took over {} terminals", "zemterm-agent: tog över {} terminaler", self.tabs.len(),)
        );
    }
}

struct Resume {
    lock: RawFd,
    listen: RawFd,
    scrollback: usize,
    windows: Vec<WindowMeta>,
    tabs: Vec<Saved>,
}

fn read_resume(fd: RawFd) -> io::Result<Resume> {
    // SAFETY: the old server passed this descriptor on for this.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, tr!("unknown format", "okänt format"));
    let mut d = Dec { buf: data.get(4..).ok_or_else(bad)? };
    if d.u8() != Some(1) {
        return Err(bad());
    }
    let format = d.u32().filter(|v| matches!(*v, 1 | RESUME_FORMAT)).ok_or_else(bad)?;
    let parse = |d: &mut Dec| -> Option<Resume> {
        let (lock, listen, scrollback) = (d.i32()?, d.i32()?, d.u32()? as usize);
        let windows = d.windows()?;
        let n = d.count()?;
        let mut tabs = Vec::new();
        for _ in 0..n {
            tabs.push(Saved {
                id: d.u32()?,
                pid: d.i32()?,
                master: d.i32()?,
                size: pty::WinSize { cols: d.u16()?, rows: d.u16()?, cell_width: d.u16()?, cell_height: d.u16()? },
                encoding: if format == 1 {
                    if d.u8()? != 0 { "UTF-8".into() } else { String::new() }
                } else {
                    d.str()?
                },
                exited: d.u8()? != 0,
                picture: d.bytes()?,
            });
        }
        Some(Resume { lock, listen, scrollback, windows, tabs })
    };
    parse(&mut d).ok_or_else(bad)
}

/// Run a command without a terminal, with a time limit.
fn run_command(argv: &[String], timeout: Duration) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    let Some((program, args)) = argv.split_first() else {
        return (Some(127), Vec::new(), tr!("empty command", "tomt kommando").into());
    };
    let child =
        Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (Some(127), Vec::new(), format!("{program}: {e}").into_bytes()),
    };
    let collect = |r: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let so = collect(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let se = collect(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            },
        }
    };
    let stdout = so.join().unwrap_or_default();
    let mut stderr = se.join().unwrap_or_default();
    if code.is_none() && stderr.is_empty() {
        stderr = tr!("timed out", "tidsgränsen överskreds").into();
    }
    (code, stdout, stderr)
}
