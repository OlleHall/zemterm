//! zemterm-agent: runs the terminals of `zemterm --connect` windows on this machine.
//!
//! One server per user (`--server`) keeps the terminals, so that they live on when the
//! connection ends and come back with the next one, from any computer. zemterm starts the
//! agent over ssh without arguments; it connects to the server (starting it when there is
//! none) and passes the bytes of the ssh channel through (see `attach.rs`). The protocol is
//! in `src/proto.rs`. The server opens a PTY per tab and keeps a terminal emulator per tab,
//! so that a window that shows the tab again gets its screen and scrollback, and reports
//! what runs in each terminal, read from /proc here.

#[allow(dead_code)]
#[path = "../../src/encoding.rs"]
mod encoding;
#[allow(dead_code)]
#[path = "../../src/inbox.rs"]
mod inbox;
#[allow(dead_code)]
#[path = "../../src/lang.rs"]
mod lang;
#[allow(dead_code)]
#[path = "../../src/proto.rs"]
mod proto;
#[allow(dead_code)]
#[path = "../../src/pty.rs"]
mod pty;
#[allow(dead_code)]
#[path = "../../src/screen.rs"]
mod screen;

#[allow(dead_code)]
#[path = "../../src/queue.rs"]
mod queue;

mod attach;
mod scope;
mod server;
mod terms;

use std::ffi::CStr;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use crate::lang::tr;

fn main() {
    // zemterm says it to the agent that ssh starts, which passes it on to the server it starts.
    lang::set_code(&std::env::var("ZEMTERM_LANG").unwrap_or_default());
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version") => println!("zemterm-agent {}", proto::VERSION),
        Some("--server") => server::run(None),
        Some("--resume") => match args.next().and_then(|a| a.parse().ok()) {
            Some(fd) => server::run(Some(fd)),
            None => {
                eprintln!("{}", tr!("zemterm-agent: --resume needs a file", "zemterm-agent: --resume behöver en fil",))
            },
        },
        _ => attach::run(),
    }
}

/// The files of the server, in `~/.local/zemterm` next to the agent. Named after the host,
/// as a home directory may be shared by several.
pub struct Paths {
    pub dir: PathBuf,
    host: String,
}

impl Paths {
    pub fn new() -> io::Result<Paths> {
        let home = home();
        if home.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, tr!("HOME is not set", "HOME är inte satt")));
        }
        let dir = PathBuf::from(home).join(".local/zemterm");
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let host =
            host_name().chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
        Ok(Paths { dir, host })
    }

    /// `server-<host>.<ext>`: the name in `dir` (the socket is reached by this relative name
    /// from `dir`, as the full path may be too long for a socket address).
    pub fn name(&self, ext: &str) -> String {
        format!("server-{}.{ext}", self.host)
    }

    pub fn path(&self, ext: &str) -> PathBuf {
        self.dir.join(self.name(ext))
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub fn user_name() -> String {
    if let Some(u) = ["USER", "LOGNAME"].iter().find_map(|v| std::env::var(v).ok().filter(|u| !u.is_empty())) {
        return u;
    }
    // SAFETY: getpwuid returns a pointer to static storage or null.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            return CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        }
    }
    String::new()
}

pub fn host_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is large enough and gethostname NUL-terminates within it.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) } == 0;
    if !ok {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}
