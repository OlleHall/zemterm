//! What ssh starts: connects to the server of this user (starting it when there is none) and
//! passes the bytes of the ssh channel through until either side ends.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::lang::{self, tr, trf};
use crate::proto::{self, AttachHello};
use crate::{Paths, scope};

pub fn run() {
    if let Err(e) = attach() {
        // zemterm shows the last line ssh printed on stderr.
        eprintln!("zemterm-agent: {e}");
        std::process::exit(1);
    }
}

fn attach() -> Result<(), String> {
    let paths = Paths::new().map_err(|e| format!("~/.local/zemterm: {e}"))?;
    std::env::set_current_dir(&paths.dir).map_err(|e| format!("{}: {e}", paths.dir.display()))?;
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let hello = AttachHello {
        version: proto::VERSION,
        build: crate::server::BUILD,
        exe,
        auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default(),
        lang: lang::code().into(),
    };
    // A server of an older agent may still be in the cgroup of the ssh login that started it,
    // where logind can kill it when that ends (see `scope.rs`); and replacing the server ends
    // the connections. So it moves out first.
    if let Some(pid) = running_server(&paths)
        && scope::in_login(pid)
        && let Err(e) = scope::leave_login(pid)
    {
        eprintln!(
            "{}",
            trf!(
                "zemterm-agent: could not move the server out of the login: {e}",
                "zemterm-agent: kunde inte flytta servern ur inloggningen: {e}",
            )
        );
    }
    // A newer agent replaces the server first: then it is reached again.
    for _ in 0..5 {
        let mut stream = connect(&paths)?;
        stream
            .write_all(&hello.encode())
            .map_err(|e| trf!("the server does not answer: {e}", "servern svarar inte: {e}",))?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let line = line.trim_end();
        if line == proto::ATTACH_OK {
            proxy(reader, stream);
            return Ok(());
        }
        if let Some(why) = line.strip_prefix(proto::ATTACH_ERROR) {
            return Err(why.trim().to_string());
        }
        // Upgrading (or gone): wait until the old server has let go.
        let _ = io::copy(&mut reader, &mut io::sink());
        thread::sleep(Duration::from_millis(100));
    }
    let why = tr!(
        "the server was restarted several times without answering",
        "servern startades om flera gånger utan att svara"
    );
    Err(why.into())
}

/// The process id of the server, if one runs.
fn running_server(paths: &Paths) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(paths.path("pid")).ok()?.trim().parse().ok()?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    exe.starts_with(&paths.dir).then_some(pid)
}

/// The server's socket, starting the server when nobody listens.
fn connect(paths: &Paths) -> Result<UnixStream, String> {
    let socket = paths.name("sock");
    if let Ok(s) = UnixStream::connect(&socket) {
        return Ok(s);
    }
    start_server(paths)?;
    for _ in 0..200 {
        thread::sleep(Duration::from_millis(25));
        if let Ok(s) = UnixStream::connect(&socket) {
            return Ok(s);
        }
    }
    Err(trf!("the server did not start, see {}", "servern startade inte, se {}", paths.path("log").display()))
}

/// Start `--server` in a session of its own, so that it lives on when ssh ends.
fn start_server(paths: &Paths) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log = paths.path("log");
    // Keep the log small: it starts over when it has grown.
    let big = std::fs::metadata(&log).is_ok_and(|m| m.len() > 1 << 20);
    let log =
        OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(&log).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("--server").stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child =
        cmd.spawn().map_err(|e| trf!("could not start the server: {e}", "kunde inte starta servern: {e}"))?;
    // Reaped if it ends while this runs (another server won the race).
    thread::spawn(move || child.wait());
    Ok(())
}

/// Pass bytes both ways until the server or ssh is done.
fn proxy(from_server: BufReader<UnixStream>, stream: UnixStream) {
    // SAFETY: fds 0 and 1 are the ssh channel; nothing else here uses them.
    let mut stdin = unsafe { File::from_raw_fd(0) };
    let mut stdout = unsafe { File::from_raw_fd(1) };
    let mut to_server = stream;
    thread::spawn(move || {
        let mut buf = vec![0u8; 1 << 16];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if to_server.write_all(&buf[..n]).is_err() {
                        break;
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
                Err(_) => break,
            }
        }
        // zemterm is gone: the server keeps the terminals.
        let _ = to_server.shutdown(std::net::Shutdown::Both);
    });
    // By hand: io::copy holds back what the BufReader has read ahead until the end.
    let ahead = from_server.buffer().to_vec();
    let mut from_server = from_server.into_inner();
    let mut ok = stdout.write_all(&ahead).is_ok();
    let mut buf = vec![0u8; 1 << 16];
    while ok {
        match from_server.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => ok = stdout.write_all(&buf[..n]).is_ok(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
            Err(_) => break,
        }
    }
    std::process::exit(0);
}
