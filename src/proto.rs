//! The protocol between zemterm and `zemterm-agent`, spoken over the stdin and stdout of an
//! ssh connection. The agent first prints a text line (`ZEMTERM-AGENT <version>`), so that the
//! client can skip whatever a login script printed, then both sides send frames:
//! a little-endian `u32` length followed by a type byte and the fields. Fields added at the
//! end of a frame are skipped by an older reader.
//!
//! The agent on the host is one server per user that keeps the terminals when the connection
//! ends (see `agent/src/server.rs`); the program that ssh starts connects to it over a Unix
//! socket, says `AttachHello` and then passes the bytes through.
//!
//! Shared by both programs (`#[path]` include in the agent), so it only uses std.

use std::io::{self, Read};

pub const VERSION: u32 = 5;
/// First line from a running agent.
pub const GREETING: &str = "ZEMTERM-AGENT";
/// Printed by the bootstrap script when the agent is missing, followed by `uname -m`.
pub const NEED: &str = "ZEMTERM-NEED";
const MAX_FRAME: usize = 64 << 20;

/// What the agent reports about the processes of a terminal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcInfo {
    /// Foreground process group, 0 when unknown.
    pub fg_pgrp: i32,
    /// Name of the foreground process (or the shell).
    pub name: String,
    /// Its working directory.
    pub cwd: String,
    /// Working directory of the shell.
    pub shell_cwd: String,
    /// The foreground job runs as root (or logs in as root with ssh).
    pub root: bool,
    /// Command line of the foreground process.
    pub cmdline: Vec<String>,
}

/// A tab as a window shows it: the terminal and the names given to the tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabMeta {
    pub id: u32,
    /// Given by renaming the tab.
    pub custom: String,
    /// Given by a tab group.
    pub group: String,
}

/// A window and its tabs, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowMeta {
    pub tabs: Vec<TabMeta>,
    pub active: u32,
}

/// Who shows a window of the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Owner {
    /// The connection that is told.
    Here,
    /// Another connection, from the computer named.
    Elsewhere(String),
    /// None: its window was closed, or the connection ended.
    Nobody,
}

/// A window of the host, for `FromAgent::State`.
#[derive(Clone, Debug, PartialEq)]
pub struct HostWindow {
    pub owner: Owner,
    pub layout: WindowMeta,
    /// What runs in each tab, for menus.
    pub titles: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToAgent {
    /// Start a terminal. An empty `argv` means the user's login shell, an empty `cwd` home.
    Open {
        id: u32,
        cols: u16,
        rows: u16,
        cell_w: u16,
        cell_h: u16,
        encoding: String,
        cwd: String,
        argv: Vec<String>,
    },
    Input {
        id: u32,
        data: Vec<u8>,
    },
    Resize {
        id: u32,
        cols: u16,
        rows: u16,
        cell_w: u16,
        cell_h: u16,
    },
    /// Update both the remote decoder and the IUTF8 line discipline.
    Encoding {
        id: u32,
        name: String,
    },
    /// The tab was closed: hang up its shell.
    Close {
        id: u32,
    },
    /// Run a command without a terminal and report its output.
    Run {
        req: u32,
        timeout_ms: u32,
        argv: Vec<String>,
    },
    /// Save a file for the programs of the tabs (see `inbox.rs`); the agent answers `Saved`.
    Save {
        req: u32,
        name: String,
        data: Vec<u8>,
    },
    /// First frame: the name of the client's computer and its number of scrollback lines.
    Hello {
        name: String,
        scrollback: u32,
    },
    /// Show terminal `id` here (taking it from another connection). The agent sends its
    /// picture as output. When it is gone, a login shell is started in `cwd` instead.
    Attach {
        id: u32,
        cols: u16,
        rows: u16,
        cell_w: u16,
        cell_h: u16,
        encoding: String,
        cwd: String,
    },
    /// The window of the tab was closed: the terminal keeps running unseen.
    Detach {
        id: u32,
    },
    /// The windows shown here, after every change.
    Layout {
        windows: Vec<WindowMeta>,
    },
    Pong {
        n: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FromAgent {
    Hello {
        version: u32,
        user: String,
        host: String,
        home: String,
    },
    Opened {
        id: u32,
        pid: i32,
        encoding: String,
    },
    /// v5 agents transcode output and snapshots to UTF-8. Older agents relay raw PTY data.
    Output {
        id: u32,
        data: Vec<u8>,
        utf8: bool,
    },
    Info {
        id: u32,
        info: ProcInfo,
    },
    /// The shell ended. `code` is `None` when it was killed by a signal; `error` tells why
    /// it could not be started.
    Exited {
        id: u32,
        code: Option<i32>,
        error: String,
    },
    /// No more output will come from the terminal.
    Closed {
        id: u32,
    },
    RunDone {
        req: u32,
        code: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    /// Where the file of `Save` was put, or why it could not be.
    Saved {
        req: u32,
        path: String,
        error: String,
    },
    /// The windows on the host; sent after `Hello` and whenever they change.
    State {
        windows: Vec<HostWindow>,
    },
    /// Is the connection still there? Answered with `Pong`.
    Ping {
        n: u32,
    },
    /// The terminal is shown by another connection now, from the computer `by`.
    Taken {
        id: u32,
        by: String,
    },
}

/// What the program started by ssh tells the server when it connects: its protocol version,
/// when it was built and its path (a newer agent replaces the running server), and the ssh
/// agent of the connection.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachHello {
    pub version: u32,
    pub build: u64,
    pub exe: String,
    pub auth_sock: String,
    /// The language of zemterm (`lang::code`); empty from agents before it was sent.
    pub lang: String,
}

/// The server's answer to `AttachHello`, a text line; after `OK` comes the protocol.
pub const ATTACH_OK: &str = "OK";
/// The server is replaced by the connecting agent: connect again.
pub const ATTACH_UPGRADE: &str = "UPGRADE";
/// Followed by why the connection is refused.
pub const ATTACH_ERROR: &str = "ERROR";

impl AttachHello {
    pub fn encode(&self) -> Vec<u8> {
        Enc::new(1)
            .u32(self.version)
            .u32(self.build as u32)
            .u32((self.build >> 32) as u32)
            .str(&self.exe)
            .str(&self.auth_sock)
            .str(&self.lang)
            .finish()
    }

    pub fn decode(body: &[u8]) -> Option<AttachHello> {
        let mut d = Dec { buf: body };
        if d.u8()? != 1 {
            return None;
        }
        let version = d.u32()?;
        let build = d.u32()? as u64 | (d.u32()? as u64) << 32;
        Some(AttachHello { version, build, exe: d.str()?, auth_sock: d.str()?, lang: d.str().unwrap_or_default() })
    }
}

/// Builds a frame.
#[derive(Default)]
pub struct Enc(Vec<u8>);

impl Enc {
    pub fn new(kind: u8) -> Enc {
        Enc(vec![0, 0, 0, 0, kind])
    }
    pub fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    pub fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i32(self, v: i32) -> Self {
        self.u32(v as u32)
    }
    pub fn code(self, v: Option<i32>) -> Self {
        match v {
            Some(c) => self.u8(1).i32(c),
            None => self.u8(0).i32(0),
        }
    }
    pub fn bytes(mut self, v: &[u8]) -> Self {
        self = self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }
    pub fn str(self, v: &str) -> Self {
        self.bytes(v.as_bytes())
    }
    pub fn strs(mut self, v: &[String]) -> Self {
        self = self.u32(v.len() as u32);
        for s in v {
            self = self.str(s);
        }
        self
    }
    pub fn windows(mut self, v: &[WindowMeta]) -> Self {
        self = self.u32(v.len() as u32);
        for w in v {
            self = self.window(w);
        }
        self
    }
    pub fn window(mut self, w: &WindowMeta) -> Self {
        self = self.u32(w.active).u32(w.tabs.len() as u32);
        for t in &w.tabs {
            self = self.u32(t.id).str(&t.custom).str(&t.group);
        }
        self
    }
    pub fn finish(mut self) -> Vec<u8> {
        let len = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&len.to_le_bytes());
        self.0
    }
}

/// Reads the fields of a frame body.
pub struct Dec<'a> {
    pub buf: &'a [u8],
}

impl<'a> Dec<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.buf.len() < n {
            return None;
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Some(head)
    }
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub fn i32(&mut self) -> Option<i32> {
        Some(self.u32()? as i32)
    }
    pub fn code(&mut self) -> Option<Option<i32>> {
        let has = self.u8()?;
        let v = self.i32()?;
        Some((has != 0).then_some(v))
    }
    pub fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.u32()? as usize;
        Some(self.take(n)?.to_vec())
    }
    pub fn str(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?).ok()
    }
    /// v4 only sent the IUTF8 flag. Empty means an unspecified legacy encoding.
    fn encoding(&mut self, utf8: bool) -> String {
        self.str().unwrap_or_else(|| if utf8 { "UTF-8".into() } else { String::new() })
    }

    pub fn strs(&mut self) -> Option<Vec<String>> {
        let n = self.count()?;
        (0..n).map(|_| self.str()).collect()
    }
    /// A number of items, each at least a byte (so a bad count can not allocate much).
    pub fn count(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= self.buf.len()).then_some(n)
    }
    pub fn windows(&mut self) -> Option<Vec<WindowMeta>> {
        let n = self.count()?;
        (0..n).map(|_| self.window()).collect()
    }
    pub fn window(&mut self) -> Option<WindowMeta> {
        let active = self.u32()?;
        let n = self.count()?;
        let tabs = (0..n)
            .map(|_| Some(TabMeta { id: self.u32()?, custom: self.str()?, group: self.str()? }))
            .collect::<Option<_>>()?;
        Some(WindowMeta { tabs, active })
    }
}

impl ToAgent {
    /// The whole frame, length included.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToAgent::Open { id, cols, rows, cell_w, cell_h, encoding, cwd, argv } => Enc::new(1)
                .u32(*id)
                .u16(*cols)
                .u16(*rows)
                .u16(*cell_w)
                .u16(*cell_h)
                .u8((encoding == "UTF-8") as u8)
                .str(cwd)
                .strs(argv)
                .str(encoding),
            ToAgent::Input { id, data } => Enc::new(2).u32(*id).bytes(data),
            ToAgent::Resize { id, cols, rows, cell_w, cell_h } => {
                Enc::new(3).u32(*id).u16(*cols).u16(*rows).u16(*cell_w).u16(*cell_h)
            },
            ToAgent::Encoding { id, name } => Enc::new(4).u32(*id).u8((name == "UTF-8") as u8).str(name),
            ToAgent::Close { id } => Enc::new(5).u32(*id),
            ToAgent::Run { req, timeout_ms, argv } => Enc::new(6).u32(*req).u32(*timeout_ms).strs(argv),
            ToAgent::Save { req, name, data } => Enc::new(7).u32(*req).str(name).bytes(data),
            ToAgent::Hello { name, scrollback } => Enc::new(8).str(name).u32(*scrollback),
            ToAgent::Attach { id, cols, rows, cell_w, cell_h, encoding, cwd } => Enc::new(9)
                .u32(*id)
                .u16(*cols)
                .u16(*rows)
                .u16(*cell_w)
                .u16(*cell_h)
                .u8((encoding == "UTF-8") as u8)
                .str(cwd)
                .str(encoding),
            ToAgent::Detach { id } => Enc::new(10).u32(*id),
            ToAgent::Layout { windows } => Enc::new(11).windows(windows),
            ToAgent::Pong { n } => Enc::new(12).u32(*n),
        }
        .finish()
    }

    /// Decode a frame body (without the length).
    pub fn decode(body: &[u8]) -> Option<ToAgent> {
        let mut d = Dec { buf: body };
        let msg = match d.u8()? {
            kind @ (1 | 9) => {
                let id = d.u32()?;
                let (cols, rows, cell_w, cell_h) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?);
                let utf8 = d.u8()? != 0;
                let cwd = d.str()?;
                if kind == 1 {
                    let argv = d.strs()?;
                    ToAgent::Open { id, cols, rows, cell_w, cell_h, cwd, argv, encoding: d.encoding(utf8) }
                } else {
                    ToAgent::Attach { id, cols, rows, cell_w, cell_h, cwd, encoding: d.encoding(utf8) }
                }
            },
            2 => ToAgent::Input { id: d.u32()?, data: d.bytes()? },
            3 => ToAgent::Resize { id: d.u32()?, cols: d.u16()?, rows: d.u16()?, cell_w: d.u16()?, cell_h: d.u16()? },
            4 => {
                let id = d.u32()?;
                let utf8 = d.u8()? != 0;
                ToAgent::Encoding { id, name: d.encoding(utf8) }
            },
            5 => ToAgent::Close { id: d.u32()? },
            6 => ToAgent::Run { req: d.u32()?, timeout_ms: d.u32()?, argv: d.strs()? },
            7 => ToAgent::Save { req: d.u32()?, name: d.str()?, data: d.bytes()? },
            8 => ToAgent::Hello { name: d.str()?, scrollback: d.u32()? },
            10 => ToAgent::Detach { id: d.u32()? },
            11 => ToAgent::Layout { windows: d.windows()? },
            12 => ToAgent::Pong { n: d.u32()? },
            _ => return None,
        };
        Some(msg)
    }
}

impl FromAgent {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            FromAgent::Hello { version, user, host, home } => Enc::new(1).u32(*version).str(user).str(host).str(home),
            FromAgent::Opened { id, pid, encoding } => Enc::new(2).u32(*id).i32(*pid).str(encoding),
            FromAgent::Output { id, data, utf8 } => Enc::new(3).u32(*id).bytes(data).u8(*utf8 as u8),
            FromAgent::Info { id, info } => Enc::new(4)
                .u32(*id)
                .i32(info.fg_pgrp)
                .str(&info.name)
                .str(&info.cwd)
                .str(&info.shell_cwd)
                .u8(info.root as u8)
                .strs(&info.cmdline),
            FromAgent::Exited { id, code, error } => Enc::new(5).u32(*id).code(*code).str(error),
            FromAgent::Closed { id } => Enc::new(6).u32(*id),
            FromAgent::RunDone { req, code, stdout, stderr } => {
                Enc::new(7).u32(*req).code(*code).bytes(stdout).bytes(stderr)
            },
            FromAgent::Saved { req, path, error } => Enc::new(8).u32(*req).str(path).str(error),
            FromAgent::State { windows } => {
                let mut e = Enc::new(9).u32(windows.len() as u32);
                for w in windows {
                    e = match &w.owner {
                        Owner::Here => e.u8(0).str(""),
                        Owner::Elsewhere(name) => e.u8(1).str(name),
                        Owner::Nobody => e.u8(2).str(""),
                    };
                    e = e.window(&w.layout).strs(&w.titles);
                }
                e
            },
            FromAgent::Ping { n } => Enc::new(10).u32(*n),
            FromAgent::Taken { id, by } => Enc::new(11).u32(*id).str(by),
        }
        .finish()
    }

    pub fn decode(body: &[u8]) -> Option<FromAgent> {
        let mut d = Dec { buf: body };
        let msg = match d.u8()? {
            1 => FromAgent::Hello { version: d.u32()?, user: d.str()?, host: d.str()?, home: d.str()? },
            2 => FromAgent::Opened { id: d.u32()?, pid: d.i32()?, encoding: d.str().unwrap_or_default() },
            3 => FromAgent::Output { id: d.u32()?, data: d.bytes()?, utf8: d.u8().unwrap_or(0) != 0 },
            4 => FromAgent::Info {
                id: d.u32()?,
                info: ProcInfo {
                    fg_pgrp: d.i32()?,
                    name: d.str()?,
                    cwd: d.str()?,
                    shell_cwd: d.str()?,
                    root: d.u8()? != 0,
                    cmdline: d.strs()?,
                },
            },
            5 => FromAgent::Exited { id: d.u32()?, code: d.code()?, error: d.str()? },
            6 => FromAgent::Closed { id: d.u32()? },
            7 => FromAgent::RunDone { req: d.u32()?, code: d.code()?, stdout: d.bytes()?, stderr: d.bytes()? },
            8 => FromAgent::Saved { req: d.u32()?, path: d.str()?, error: d.str()? },
            9 => {
                let n = d.count()?;
                let windows = (0..n)
                    .map(|_| {
                        let owner = match (d.u8()?, d.str()?) {
                            (0, _) => Owner::Here,
                            (1, name) => Owner::Elsewhere(name),
                            _ => Owner::Nobody,
                        };
                        Some(HostWindow { owner, layout: d.window()?, titles: d.strs()? })
                    })
                    .collect::<Option<_>>()?;
                FromAgent::State { windows }
            },
            10 => FromAgent::Ping { n: d.u32()? },
            11 => FromAgent::Taken { id: d.u32()?, by: d.str()? },
            _ => return None,
        };
        Some(msg)
    }
}

/// Read one frame body. `Ok(None)` at a clean end of the stream.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {},
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("felaktig ram ({len} byte)")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_to(m: ToAgent) {
        let frame = m.encode();
        let body = read_frame(&mut &frame[..]).unwrap().unwrap();
        assert_eq!(ToAgent::decode(&body), Some(m));
    }

    fn roundtrip_from(m: FromAgent) {
        let frame = m.encode();
        let body = read_frame(&mut &frame[..]).unwrap().unwrap();
        assert_eq!(FromAgent::decode(&body), Some(m));
    }

    #[test]
    fn frames_roundtrip() {
        roundtrip_to(ToAgent::Open {
            id: 7,
            cols: 80,
            rows: 24,
            cell_w: 9,
            cell_h: 18,
            encoding: "ISO-8859-1".into(),
            cwd: "/home/åsa".into(),
            argv: vec!["ssh".into(), "-t".into(), "host".into()],
        });
        roundtrip_to(ToAgent::Input { id: 1, data: b"ls\r".to_vec() });
        roundtrip_to(ToAgent::Resize { id: 1, cols: 1, rows: 2, cell_w: 3, cell_h: 4 });
        roundtrip_to(ToAgent::Encoding { id: 1, name: "IBM437".into() });
        roundtrip_to(ToAgent::Close { id: u32::MAX });
        roundtrip_to(ToAgent::Run { req: 3, timeout_ms: 20_000, argv: vec![] });
        roundtrip_to(ToAgent::Save { req: 4, name: "bild.png".into(), data: vec![0x89, b'P', 0] });
        roundtrip_to(ToAgent::Hello { name: "laptop".into(), scrollback: 10_000 });
        roundtrip_to(ToAgent::Attach {
            id: 9,
            cols: 80,
            rows: 24,
            cell_w: 9,
            cell_h: 18,
            encoding: "ISO-8859-1".into(),
            cwd: "~/a".into(),
        });
        roundtrip_to(ToAgent::Detach { id: 9 });
        let tab = |id: u32| TabMeta { id, custom: format!("namn {id}"), group: String::new() };
        let windows = vec![WindowMeta { tabs: vec![tab(1), tab(7)], active: 1 }, WindowMeta::default()];
        roundtrip_to(ToAgent::Layout { windows: windows.clone() });
        roundtrip_to(ToAgent::Pong { n: 3 });
        roundtrip_from(FromAgent::Hello {
            version: VERSION,
            user: "me".into(),
            host: "janeway".into(),
            home: "/home/me".into(),
        });
        roundtrip_from(FromAgent::Opened { id: 1, pid: -5, encoding: "UTF-8".into() });
        roundtrip_from(FromAgent::Output { id: 1, data: vec![0, 255, 27], utf8: true });
        roundtrip_from(FromAgent::Info {
            id: 2,
            info: ProcInfo {
                fg_pgrp: 99,
                name: "vim".into(),
                cwd: "/tmp".into(),
                shell_cwd: "/".into(),
                root: true,
                cmdline: vec!["vim".into(), "a b".into()],
            },
        });
        roundtrip_from(FromAgent::Exited { id: 1, code: None, error: "nope".into() });
        roundtrip_from(FromAgent::Exited { id: 1, code: Some(-1), error: String::new() });
        roundtrip_from(FromAgent::Closed { id: 4 });
        roundtrip_from(FromAgent::RunDone { req: 1, code: Some(0), stdout: b"x".to_vec(), stderr: vec![] });
        roundtrip_from(FromAgent::Saved {
            req: 4,
            path: "/home/me/.cache/zemterm/files/image.png".into(),
            error: String::new(),
        });
        let host = |owner, layout| HostWindow { owner, layout, titles: vec!["~ : bash".into()] };
        roundtrip_from(FromAgent::State {
            windows: vec![
                host(Owner::Here, windows[0].clone()),
                host(Owner::Elsewhere("laptop".into()), windows[1].clone()),
                host(Owner::Nobody, windows[0].clone()),
            ],
        });
        roundtrip_from(FromAgent::Ping { n: 1 });
        roundtrip_from(FromAgent::Taken { id: 2, by: "laptop".into() });
        let hello = AttachHello {
            version: VERSION,
            build: 1 << 40 | 7,
            exe: "/home/me/.local/zemterm/a".into(),
            auth_sock: String::new(),
            lang: "sv".into(),
        };
        assert_eq!(AttachHello::decode(&read_frame(&mut &hello.encode()[..]).unwrap().unwrap()), Some(hello));
    }

    #[test]
    fn reads_v4_frames() {
        let open = Enc::new(1).u32(8).u16(80).u16(24).u16(8).u16(16).u8(1).str("").strs(&[]).finish();
        assert!(matches!(ToAgent::decode(&open[4..]), Some(ToAgent::Open { encoding, .. }) if encoding == "UTF-8"));
        let output = Enc::new(3).u32(8).bytes(&[0xe5]).finish();
        assert!(matches!(FromAgent::decode(&output[4..]), Some(FromAgent::Output { utf8: false, .. })));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(ToAgent::decode(&[1, 2]), None);
        assert_eq!(FromAgent::decode(&[99]), None);
        // A string count larger than the frame must not allocate or panic.
        assert_eq!(ToAgent::decode(&[6, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255]), None);
        let mut stream: &[u8] = &[0, 0, 0, 0];
        assert!(read_frame(&mut stream).is_err());
        let mut empty: &[u8] = &[];
        assert!(read_frame(&mut empty).unwrap().is_none());
    }
}
