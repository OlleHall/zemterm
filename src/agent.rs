//! `zemterm --connect=HOST`: every tab runs on HOST. One ssh connection to `zemterm-agent`
//! there carries the terminals of all windows (see `proto.rs`). The agent is copied to
//! `~/.local/zemterm/` on the host when it is missing or another version. The terminals live
//! on in the agent's server when the connection ends, and come back with the next one.
//!
//! When the agent can not run there (another architecture, no agent here), the tabs fall
//! back to plain `ssh` with fewer features.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use winit::event_loop::EventLoopProxy;

use crate::config::RemoteHost;
use crate::lang::{self, tr, trf};
use crate::proto::{self, FromAgent, HostWindow, ProcInfo, ToAgent, WindowMeta};
use crate::session::{SessionId, UserEvent};

/// The host of a `--connect` process.
#[derive(Clone, Debug)]
pub struct Target {
    /// Name shown in titles and used for the profile.
    pub label: String,
    pub host: RemoteHost,
}

impl Target {
    /// A host from Settings → Remote Connections (by name or destination), or else an
    /// ssh destination as given.
    pub fn resolve(arg: &str, hosts: &[RemoteHost]) -> Target {
        let arg = arg.trim();
        let found = hosts
            .iter()
            .find(|h| h.label() == arg)
            .or_else(|| hosts.iter().find(|h| h.host.trim() == arg));
        match found {
            Some(h) => Target { label: h.label().to_string(), host: h.clone() },
            None => Target {
                label: arg.to_string(),
                host: RemoteHost { name: String::new(), host: arg.to_string(), ssh_args: String::new() },
            },
        }
    }
}

pub enum Event {
    /// Progress while connecting, e.g. installing the agent.
    Status(String),
    /// The windows on the host. The first one of a connection means it is up.
    State(Vec<HostWindow>),
    /// The agent can not be used on the host; tabs run plain ssh instead.
    Plain(String),
    /// The connection failed or broke.
    Lost(String),
    /// The terminal of a tab is shown by another connection now, from the computer `by`.
    Taken { session: SessionId, by: String },
}

/// A terminal on the host as its tab sees it; updated by the connection thread.
#[derive(Default)]
pub struct RemoteTerm {
    pub pid: i32,
    pub info: ProcInfo,
}

pub type RunResult = Result<(Option<i32>, Vec<u8>, Vec<u8>), String>;
/// Path of a saved file on the host, or why it could not be saved.
pub type SaveResult = Result<String, String>;

struct TermEntry {
    session: SessionId,
    /// Output for the tab's reader thread; dropped when the terminal has no more output.
    output: Option<mpsc::Sender<Vec<u8>>>,
    state: Arc<Mutex<RemoteTerm>>,
}

#[derive(Default)]
struct Inner {
    /// Why the connection is gone.
    dead: Option<String>,
    home: String,
    /// By the terminal's number on the host.
    terms: HashMap<u32, TermEntry>,
    /// The host's number of the terminal of each tab.
    ids: HashMap<SessionId, u32>,
    runs: HashMap<u32, mpsc::Sender<RunResult>>,
    saves: HashMap<u32, mpsc::Sender<SaveResult>>,
    next_req: u32,
    /// Messages for terminals wait here until `release` (see `Client::connect`).
    held: Option<Vec<ToAgent>>,
}

pub struct Client {
    pub generation: u64,
    label: String,
    /// Frames for the agent; written once the connection is up.
    tx: mpsc::Sender<Vec<u8>>,
    inner: Arc<Mutex<Inner>>,
    proxy: EventLoopProxy<UserEvent>,
    /// Makes numbers for new terminals.
    ids: RandomState,
}

impl Client {
    /// Start connecting in the background. Terminals can be opened right away; they start
    /// when the agent is up. With `hold`, nothing is sent for them until `release`, so that
    /// tabs opened meanwhile can give way to the windows the host still has.
    pub fn connect(target: &Target, generation: u64, scrollback: usize, hold: bool, proxy: EventLoopProxy<UserEvent>) -> Arc<Client> {
        let (tx, rx) = mpsc::channel();
        let inner = Arc::new(Mutex::new(Inner { held: hold.then(Vec::new), ..Inner::default() }));
        let client = Arc::new(Client {
            generation,
            label: target.label.clone(),
            tx: tx.clone(),
            inner: inner.clone(),
            proxy: proxy.clone(),
            ids: RandomState::new(),
        });
        let target = target.clone();
        let hello = ToAgent::Hello { name: local_name(), scrollback: scrollback.min(u32::MAX as usize) as u32 };
        let spawned = thread::Builder::new()
            .name("agent".into())
            .spawn(move || connection(&target, generation, hello, tx, rx, &inner, &proxy));
        if let Err(e) = spawned {
            client.die(trf!("could not start a thread: {e}", "kunde inte starta tråd: {e}"));
        }
        client
    }

    pub fn is_dead(&self) -> bool {
        self.inner.lock().unwrap().dead.is_some()
    }

    /// The host's name, as shown in titles.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Home directory on the host, for "~" in tab titles.
    pub fn home(&self) -> String {
        self.inner.lock().unwrap().home.clone()
    }

    fn send(&self, msg: ToAgent) {
        let mut inner = self.inner.lock().unwrap();
        match &mut inner.held {
            Some(held) => held.push(msg),
            None => {
                let _ = self.tx.send(msg.encode());
            },
        }
    }

    /// Send what waited (see `connect`), except for the tabs in `drop`, which are given up.
    pub fn release(&self, drop: &[SessionId]) {
        let mut inner = self.inner.lock().unwrap();
        let Some(held) = inner.held.take() else { return };
        let gone: Vec<u32> = drop.iter().filter_map(|s| inner.ids.remove(s)).collect();
        for id in &gone {
            inner.terms.remove(id);
        }
        for msg in held {
            let id = match &msg {
                ToAgent::Open { id, .. }
                | ToAgent::Attach { id, .. }
                | ToAgent::Input { id, .. }
                | ToAgent::Resize { id, .. }
                | ToAgent::Utf8 { id, .. }
                | ToAgent::Close { id }
                | ToAgent::Detach { id } => Some(*id),
                _ => None,
            };
            if !id.is_some_and(|id| gone.contains(&id)) {
                let _ = self.tx.send(msg.encode());
            }
        }
    }

    fn die(&self, why: String) {
        let mut inner = self.inner.lock().unwrap();
        if inner.dead.is_none() {
            inner.dead = Some(why.clone());
            inner.terms.clear();
            inner.runs.clear();
            inner.saves.clear();
            drop(inner);
            let _ = self.proxy.send_event(UserEvent::Agent(self.generation, Event::Lost(why)));
        }
    }

    /// Register a terminal of tab `session`; `None` when the connection is gone (the tab gets
    /// the same news as the others).
    fn register(&self, session: SessionId, id: u32) -> (mpsc::Receiver<Vec<u8>>, Arc<Mutex<RemoteTerm>>, bool) {
        let (out_tx, out_rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(RemoteTerm::default()));
        let mut inner = self.inner.lock().unwrap();
        if let Some(why) = inner.dead.clone() {
            drop(inner);
            let _ = self.proxy.send_event(UserEvent::Agent(self.generation, Event::Lost(why)));
            return (out_rx, state, false);
        }
        inner.terms.insert(id, TermEntry { session, output: Some(out_tx), state: state.clone() });
        inner.ids.insert(session, id);
        (out_rx, state, true)
    }

    /// Start a terminal on the host for tab `session`. An empty `argv` runs the user's login
    /// shell. Returns the terminal's number on the host too.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &self,
        session: SessionId,
        cols: u16,
        rows: u16,
        cell: (u16, u16),
        utf8: bool,
        cwd: Option<&Path>,
        argv: &[String],
    ) -> (mpsc::Receiver<Vec<u8>>, Arc<Mutex<RemoteTerm>>, u32) {
        let id = self.new_id();
        let (out_rx, state, alive) = self.register(session, id);
        if alive {
            let cwd = cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            self.send(ToAgent::Open { id, cols, rows, cell_w: cell.0, cell_h: cell.1, utf8, cwd, argv: argv.to_vec() });
        }
        (out_rx, state, id)
    }

    /// Show terminal `id` of the host in tab `session` (it may run in a window that was
    /// closed, or on another computer). When it is gone, a shell starts in `cwd`.
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &self,
        session: SessionId,
        id: u32,
        cols: u16,
        rows: u16,
        cell: (u16, u16),
        utf8: bool,
        cwd: Option<&Path>,
    ) -> (mpsc::Receiver<Vec<u8>>, Arc<Mutex<RemoteTerm>>) {
        let (out_rx, state, alive) = self.register(session, id);
        if alive {
            let cwd = cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            self.send(ToAgent::Attach { id, cols, rows, cell_w: cell.0, cell_h: cell.1, utf8, cwd });
        }
        (out_rx, state)
    }

    /// A number for a new terminal that no other computer picks.
    fn new_id(&self) -> u32 {
        let inner = self.inner.lock().unwrap();
        let mut n = inner.next_req as u64 ^ (std::process::id() as u64) << 32;
        loop {
            n = n.wrapping_add(1);
            let id = self.ids.hash_one(n) as u32;
            if id != 0 && !inner.terms.contains_key(&id) {
                return id;
            }
        }
    }

    fn remote(&self, session: SessionId) -> Option<u32> {
        self.inner.lock().unwrap().ids.get(&session).copied()
    }

    pub fn input(&self, session: SessionId, data: Vec<u8>) {
        if let Some(id) = self.remote(session) {
            self.send(ToAgent::Input { id, data });
        }
    }

    pub fn resize(&self, session: SessionId, cols: u16, rows: u16, cell: (u16, u16)) {
        if let Some(id) = self.remote(session) {
            self.send(ToAgent::Resize { id, cols, rows, cell_w: cell.0, cell_h: cell.1 });
        }
    }

    pub fn set_utf8(&self, session: SessionId, on: bool) {
        if let Some(id) = self.remote(session) {
            self.send(ToAgent::Utf8 { id, on });
        }
    }

    /// The tab was closed: end its terminal on the host.
    pub fn close(&self, session: SessionId) {
        if let Some(id) = self.forget(session) {
            self.send(ToAgent::Close { id });
        }
    }

    /// The tab's window was closed: its terminal keeps running on the host.
    pub fn detach(&self, session: SessionId) {
        if let Some(id) = self.forget(session) {
            self.send(ToAgent::Detach { id });
        }
    }

    fn forget(&self, session: SessionId) -> Option<u32> {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.ids.remove(&session)?;
        inner.terms.remove(&id);
        Some(id)
    }

    /// The windows shown here (see `ToAgent::Layout`).
    pub fn layout(&self, windows: Vec<WindowMeta>) {
        let _ = self.tx.send(ToAgent::Layout { windows }.encode());
    }

    /// Run a command on the host without a terminal. Blocks, so it is used from threads.
    pub fn run(&self, argv: Vec<String>, timeout: Duration) -> RunResult {
        let (tx, rx) = mpsc::channel();
        let req = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(why) = &inner.dead {
                return Err(trf!("no connection to {}: {why}", "ingen anslutning till {}: {why}", self.label));
            }
            inner.next_req += 1;
            let req = inner.next_req;
            inner.runs.insert(req, tx);
            req
        };
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let _ = self.tx.send(ToAgent::Run { req, timeout_ms, argv }.encode());
        rx.recv_timeout(timeout + Duration::from_secs(10))
            .unwrap_or_else(|_| Err(trf!("no connection to {}", "ingen anslutning till {}", self.label)))
    }

    /// Save a file on the host for the programs of the tabs (see `inbox.rs`); its path there.
    /// Blocks until it is copied, so it is used from threads.
    pub fn save(&self, name: &str, data: Vec<u8>) -> SaveResult {
        let (tx, rx) = mpsc::channel();
        let req = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(why) = &inner.dead {
                return Err(trf!("no connection to {}: {why}", "ingen anslutning till {}: {why}", self.label));
            }
            inner.next_req += 1;
            let req = inner.next_req;
            inner.saves.insert(req, tx);
            req
        };
        // Time for the copy at a slow 50 kB/s; the answer comes at once over a fast link.
        let timeout = Duration::from_secs(30) + Duration::from_millis(data.len() as u64 / 50);
        let _ = self.tx.send(ToAgent::Save { req, name: name.to_string(), data }.encode());
        let result = rx.recv_timeout(timeout);
        self.inner.lock().unwrap().saves.remove(&req);
        result.unwrap_or_else(|_| Err(trf!("no answer from {}", "inget svar från {}", self.label)))
    }
}

/// The name of this computer, shown on the host's other connections.
pub fn local_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is large enough and gethostname NUL-terminates within it.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) } == 0;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    if ok { String::from_utf8_lossy(&buf[..end]).into_owned() } else { String::new() }
}

/// The local agent binary: `$ZEMTERM_AGENT`, next to zemterm, in `../lib/zemterm`, or in the build tree.
fn local_agent() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ZEMTERM_AGENT") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    // Next to zemterm, where a package puts it (/usr/bin/zemterm, /usr/lib/zemterm/), or in the
    // build directory.
    let musl = format!("../{}-unknown-linux-musl/release/zemterm-agent", std::env::consts::ARCH);
    [dir.join("zemterm-agent"), dir.join("../lib/zemterm/zemterm-agent"), dir.join(musl)].into_iter().find(|p| p.is_file())
}

/// FNV-1a: names the agent version on the host, so a changed binary is uploaded again.
fn fingerprint(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Runs `script` with sh on the host (whatever the login shell is).
fn ssh(target: &Target, script: &str) -> Command {
    let mut cmd = Command::new("ssh");
    // ssh uses the first value given for an option, so ours come before the user's.
    cmd.args(["-T", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
        .args(target.host.ssh_args.split_whitespace())
        .arg(target.host.host.trim())
        .arg(format!("sh -c '{script}'"));
    // Ask for passwords and unknown host keys with the desktop's dialog (e.g. ksshaskpass)
    // rather than in the terminal zemterm may have been started from.
    let graphical = std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if graphical && std::env::var_os("SSH_ASKPASS").is_some() && std::env::var_os("SSH_ASKPASS_REQUIRE").is_none() {
        cmd.env("SSH_ASKPASS_REQUIRE", "prefer");
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd
}

/// The last lines ssh printed on stderr, for error messages.
fn collect_stderr(child: &mut Child) -> Arc<Mutex<String>> {
    let text = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let t = text.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = t.lock().unwrap();
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > 8192 {
                    let cut = t.len() - 4096;
                    let cut = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(0);
                    t.replace_range(..cut, "");
                }
            }
        });
    }
    text
}

fn last_line(text: &Mutex<String>) -> Option<String> {
    text.lock().unwrap().lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string)
}

enum Failure {
    /// Use plain ssh instead.
    Plain(String),
    Lost(String),
}

struct Link {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: Arc<Mutex<String>>,
}

/// Connect, installing the agent first if needed.
fn establish(target: &Target, status: &dyn Fn(String)) -> Result<Link, Failure> {
    let missing = tr!("zemterm-agent is not installed on this computer", "zemterm-agent finns inte på den här datorn");
    let path = local_agent().ok_or_else(|| Failure::Plain(missing.into()))?;
    let binary = std::fs::read(&path).map_err(|e| Failure::Plain(format!("{}: {e}", path.display())))?;
    let name = format!("zemterm-agent-{}", fingerprint(&binary));
    // The agent speaks the language of this end.
    let bootstrap = format!(
        "a=\"$HOME/.local/zemterm/{name}\"; if [ -x \"$a\" ]; then export ZEMTERM_LANG={}; exec \"$a\"; fi; \
         echo \"{} $(uname -m)\"",
        lang::code(),
        proto::NEED
    );
    for attempt in 0..2 {
        let mut child = ssh(target, &bootstrap)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Failure::Lost(trf!("could not start ssh: {e}", "kunde inte starta ssh: {e}")))?;
        let stderr = collect_stderr(&mut child);
        let stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        // Skip what login scripts print until the agent (or the bootstrap script) speaks.
        let mut line = String::new();
        let mut arch = None;
        for _ in 0..500 {
            line.clear();
            match stdout.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {},
            }
            if line.starts_with(proto::GREETING) {
                return Ok(Link { child, stdin, stdout, stderr });
            }
            if let Some(rest) = line.strip_prefix(proto::NEED) {
                arch = Some(rest.trim().to_string());
                break;
            }
        }
        let _ = child.kill();
        let code = child.wait().ok().and_then(|s| s.code());
        let Some(arch) = arch else {
            thread::sleep(Duration::from_millis(50));
            let why = last_line(&stderr).unwrap_or_else(|| match code {
                Some(c) => trf!("ssh exited with code {c}", "ssh avslutades med kod {c}"),
                None => tr!("ssh exited", "ssh avslutades").into(),
            });
            return Err(Failure::Lost(why));
        };
        if arch != std::env::consts::ARCH {
            return Err(Failure::Plain(trf!(
                "the agent is built for {}, not for {arch}",
                "agenten finns för {}, inte för {arch}",
                std::env::consts::ARCH
            )));
        }
        if attempt > 0 {
            let why = tr!("the agent could not be started on the server", "agenten kunde inte startas på servern");
            return Err(Failure::Plain(why.into()));
        }
        status(trf!("Installing zemterm-agent on {}…", "Installerar zemterm-agent på {}…", target.label));
        upload(target, &binary, &name).map_err(|e| Failure::Plain(trf!(
            "could not install the agent: {e}",
            "kunde inte installera agenten: {e}",
        )))?;
    }
    unreachable!("the second attempt returns")
}

/// Copy the agent to `~/.local/zemterm/` on the host and remove older versions.
fn upload(target: &Target, binary: &[u8], name: &str) -> Result<(), String> {
    let script = format!(
        "d=\"$HOME/.local/zemterm\"; mkdir -p \"$d\" && cd \"$d\" && cat > .upload-$$ && chmod 755 .upload-$$ \
         && mv -f .upload-$$ {name} && for f in zemterm-agent-*; do [ \"$f\" = {name} ] || rm -f \"$f\"; done"
    );
    let mut child = ssh(target, &script)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| trf!("could not start ssh: {e}", "kunde inte starta ssh: {e}"))?;
    let stderr = collect_stderr(&mut child);
    let written = child.stdin.take().map(|mut s| s.write_all(binary));
    let status = child.wait().map_err(|e| e.to_string())?;
    thread::sleep(Duration::from_millis(50));
    match (written, status.success()) {
        (Some(Ok(())), true) => Ok(()),
        _ => Err(last_line(&stderr).unwrap_or_else(|| {
            trf!("ssh exited with code {}", "ssh avslutades med kod {}", status.code().unwrap_or(-1))
        })),
    }
}

fn connection(
    target: &Target,
    generation: u64,
    hello: ToAgent,
    tx: mpsc::Sender<Vec<u8>>,
    frames: mpsc::Receiver<Vec<u8>>,
    inner: &Arc<Mutex<Inner>>,
    proxy: &EventLoopProxy<UserEvent>,
) {
    let event = |e: Event| {
        let _ = proxy.send_event(UserEvent::Agent(generation, e));
    };
    let fail = |why: String, e: Event| {
        let mut i = inner.lock().unwrap();
        i.dead = Some(why);
        i.terms.clear();
        i.runs.clear();
        i.saves.clear();
        drop(i);
        event(e);
    };
    let link = match establish(target, &|s| event(Event::Status(s))) {
        Ok(l) => l,
        Err(Failure::Plain(why)) => return fail(why.clone(), Event::Plain(why)),
        Err(Failure::Lost(why)) => return fail(why.clone(), Event::Lost(why)),
    };
    let Link { mut child, mut stdin, mut stdout, stderr } = link;

    thread::spawn(move || {
        // Who this is comes first.
        let mut ok = stdin.write_all(&hello.encode()).is_ok();
        for frame in frames.iter() {
            ok = ok && stdin.write_all(&frame).is_ok();
            while ok {
                match frames.try_recv() {
                    Ok(f) => ok = stdin.write_all(&f).is_ok(),
                    Err(_) => break,
                }
            }
            if !ok || stdin.flush().is_err() {
                break;
            }
        }
    });

    while let Ok(Some(body)) = proto::read_frame(&mut stdout) {
        let Some(msg) = FromAgent::decode(&body) else { continue };
        let mut i = inner.lock().unwrap();
        match msg {
            FromAgent::Hello { home, .. } => i.home = home,
            FromAgent::State { windows } => {
                drop(i);
                event(Event::State(windows));
            },
            FromAgent::Ping { n } => {
                let _ = tx.send(ToAgent::Pong { n }.encode());
            },
            FromAgent::Taken { id, by } => {
                if let Some(t) = i.terms.remove(&id) {
                    i.ids.remove(&t.session);
                    drop(i);
                    event(Event::Taken { session: t.session, by });
                }
            },
            FromAgent::Opened { id, pid } => {
                if let Some(t) = i.terms.get(&id) {
                    t.state.lock().unwrap().pid = pid;
                }
            },
            FromAgent::Output { id, data } => {
                if let Some(out) = i.terms.get(&id).and_then(|t| t.output.as_ref()) {
                    let _ = out.send(data);
                }
            },
            FromAgent::Info { id, info } => {
                if let Some(t) = i.terms.get(&id) {
                    t.state.lock().unwrap().info = info;
                }
            },
            FromAgent::Exited { id, code, error } => {
                // Only for tabs that are still open.
                let session = i.terms.get(&id).map(|t| {
                    if let (false, Some(out)) = (error.is_empty(), &t.output) {
                        let _ = out.send(format!("zemterm-agent: {error}\r\n").into_bytes());
                    }
                    t.session
                });
                drop(i);
                if let Some(session) = session {
                    let _ = proxy.send_event(UserEvent::Exited(session, code));
                }
            },
            FromAgent::Closed { id } => {
                if let Some(t) = i.terms.get_mut(&id) {
                    t.output = None;
                }
            },
            FromAgent::RunDone { req, code, stdout, stderr } => {
                if let Some(tx) = i.runs.remove(&req) {
                    let _ = tx.send(Ok((code, stdout, stderr)));
                }
            },
            FromAgent::Saved { req, path, error } => {
                if let Some(tx) = i.saves.remove(&req) {
                    let _ = tx.send(if error.is_empty() { Ok(path) } else { Err(error) });
                }
            },
        }
    }
    let _ = child.kill();
    let code = child.wait().ok().and_then(|s| s.code());
    thread::sleep(Duration::from_millis(50));
    let why = last_line(&stderr).unwrap_or_else(|| match code {
        Some(c) if c != 0 => trf!("ssh exited with code {c}", "ssh avslutades med kod {c}"),
        _ => tr!("the connection was lost", "anslutningen bröts").into(),
    });
    fail(why.clone(), Event::Lost(why));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_targets() {
        let hosts = vec![
            RemoteHost { name: "janeway".into(), host: "root@10.0.0.5".into(), ssh_args: "-p 2222".into() },
            RemoteHost { name: String::new(), host: "me@kirk".into(), ssh_args: String::new() },
        ];
        let t = Target::resolve("janeway", &hosts);
        assert_eq!((t.label.as_str(), t.host.ssh_args.as_str()), ("janeway", "-p 2222"));
        assert_eq!(Target::resolve("root@10.0.0.5", &hosts).label, "janeway");
        assert_eq!(Target::resolve("me@kirk", &hosts).label, "me@kirk");
        let t = Target::resolve("picard", &hosts);
        assert_eq!((t.label.as_str(), t.host.host.as_str()), ("picard", "picard"));
    }

    #[test]
    fn fingerprints_differ() {
        assert_ne!(fingerprint(b"a"), fingerprint(b"b"));
        assert_eq!(fingerprint(b"").len(), 16);
    }
}
