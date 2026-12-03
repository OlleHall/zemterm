//! Minimal Unix PTY handling.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Clone, Copy, Debug)]
pub struct WinSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

pub struct Spawned {
    pub master: OwnedFd,
    pub child: Child,
}

fn last_err<T>() -> io::Result<T> {
    Err(io::Error::last_os_error())
}

/// Open a PTY pair and start `program` on the slave side as a session leader. A `login`
/// shell gets a `-` in front of its name, so that it reads the login scripts (`.profile`).
pub fn spawn(program: &str, args: &[String], cwd: Option<&Path>, size: WinSize, login: bool) -> io::Result<Spawned> {
    let (master, slave) = unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
        if fd < 0 {
            return last_err();
        }
        let master = OwnedFd::from_raw_fd(fd);
        if libc::grantpt(fd) != 0 || libc::unlockpt(fd) != 0 {
            return last_err();
        }
        let mut name = [0 as libc::c_char; 256];
        if libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) != 0 {
            return last_err();
        }
        let sfd = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
        if sfd < 0 {
            return last_err();
        }
        (master, OwnedFd::from_raw_fd(sfd))
    };
    set_size(master.as_raw_fd(), size);

    let mut cmd = Command::new(program);
    if login {
        let name = Path::new(program).file_name().map_or(program.into(), |n| n.to_string_lossy());
        cmd.arg0(format!("-{name}"));
    }
    cmd.args(args)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "zemterm")
        .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
        .env_remove("DESKTOP_STARTUP_ID")
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("LINES")
        .env_remove("COLUMNS");
    // Inherited from a Konsole that started us; they would point scripts at the wrong terminal.
    for var in ["KONSOLE_DBUS_SERVICE", "KONSOLE_DBUS_SESSION", "KONSOLE_DBUS_WINDOW", "KONSOLE_VERSION"] {
        cmd.env_remove(var);
    }
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
        cmd.env("PWD", dir);
    }
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return last_err();
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return last_err();
            }
            for sig in [
                libc::SIGCHLD,
                libc::SIGHUP,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTERM,
                libc::SIGALRM,
                libc::SIGPIPE,
            ] {
                libc::signal(sig, libc::SIG_DFL);
            }
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::pthread_sigmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    Ok(Spawned { master, child })
}

pub fn set_size(fd: RawFd, size: WinSize) {
    let ws = libc::winsize {
        ws_row: size.rows.max(1),
        ws_col: size.cols.max(1),
        ws_xpixel: size.cols.saturating_mul(size.cell_width),
        ws_ypixel: size.rows.saturating_mul(size.cell_height),
    };
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws as *const libc::winsize);
    }
}

/// Toggle the IUTF8 line discipline flag so that the kernel line editor erases whole UTF-8
/// characters when the encoding is UTF-8.
pub fn set_utf8(fd: RawFd, on: bool) {
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut t) != 0 {
            return;
        }
        if on {
            t.c_iflag |= libc::IUTF8;
        } else {
            t.c_iflag &= !libc::IUTF8;
        }
        libc::tcsetattr(fd, libc::TCSANOW, &t);
    }
}

/// Process group currently in the foreground of the terminal.
pub fn foreground_pgrp(fd: RawFd) -> Option<i32> {
    let pgrp = unsafe { libc::tcgetpgrp(fd) };
    (pgrp > 0).then_some(pgrp)
}

pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// Effective user id of a process.
pub fn process_euid(pid: i32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// A number from `/proc/PID/stat`, counted from the field after the parenthesized name.
fn stat_field(pid: i32, n: usize) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(n)?.parse().ok()
}

/// Process group of a process (field 5 of `/proc/PID/stat`).
fn process_pgrp(pid: i32) -> Option<i32> {
    stat_field(pid, 2)
}

/// The foreground process group of the terminal a process runs in (field 8, tpgid).
pub fn terminal_pgrp(pid: i32) -> Option<i32> {
    stat_field(pid, 5).filter(|&p| p > 0)
}

/// A process called `name` in the foreground job `pgrp`: its leader or one below it in the
/// same group (as in a wrapper script).
pub fn job_process(pgrp: i32, name: &str) -> Option<i32> {
    let mut stack = vec![pgrp];
    let mut seen = 0;
    while let Some(pid) = stack.pop() {
        if process_name(pid).as_deref() == Some(name) {
            return Some(pid);
        }
        seen += 1;
        if seen > 64 {
            break;
        }
        stack.extend(process_children(pid).into_iter().filter(|&c| process_pgrp(c) == Some(pgrp)));
    }
    None
}

/// An environment variable of a process, as the process was started with it.
pub fn process_env(pid: i32, var: &str) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    raw.split(|&b| b == 0)
        .find_map(|e| e.strip_prefix(var.as_bytes())?.strip_prefix(b"="))
        .map(|v| std::ffi::OsString::from_vec(v.to_vec()))
}

fn process_children(pid: i32) -> Vec<i32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .map(|s| s.split_whitespace().filter_map(|c| c.parse().ok()).collect())
        .unwrap_or_default()
}

/// Whether the foreground job of the terminal runs as root, or logs in as root with ssh:
/// the process group leader, or a process below it in the same group (e.g. `sudo` or `ssh`
/// started from a wrapper script).
pub fn foreground_is_root(fd: RawFd) -> bool {
    let Some(pgrp) = foreground_pgrp(fd) else { return false };
    let mut stack = vec![pgrp];
    let mut seen = 0;
    while let Some(pid) = stack.pop() {
        if process_euid(pid) == Some(0) || is_root_ssh(pid) {
            return true;
        }
        seen += 1;
        if seen > 64 {
            break;
        }
        stack.extend(process_children(pid).into_iter().filter(|&c| process_pgrp(c) == Some(pgrp)));
    }
    false
}

fn is_root_ssh(pid: i32) -> bool {
    if process_name(pid).as_deref() != Some("ssh") {
        return false;
    }
    let Some(args) = process_cmdline(pid) else { return false };
    ssh_user(&args).as_deref() == Some("root")
}

/// The command line of a process.
pub fn process_cmdline(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> =
        raw.split(|&b| b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    (!args.is_empty()).then_some(args)
}

/// What a foreground job runs: the command line of its last process, so that a wrapper
/// script around ssh gives the ssh command rather than the script.
pub fn job_command(pgrp: i32) -> Option<Vec<String>> {
    let mut pid = pgrp;
    for _ in 0..16 {
        match process_children(pid).into_iter().rev().find(|&c| process_pgrp(c) == Some(pgrp)) {
            Some(child) => pid = child,
            None => break,
        }
    }
    process_cmdline(pid)
}

/// A directory as written in the settings: `~` and `~/...` are the home directory.
pub fn expand_home(dir: &str) -> PathBuf {
    let dir = dir.trim();
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match dir.strip_prefix('~') {
        Some("") => home().unwrap_or_else(|| PathBuf::from(dir)),
        Some(rest) if rest.starts_with('/') => {
            home().map(|h| h.join(rest.trim_start_matches('/'))).unwrap_or_else(|| PathBuf::from(dir))
        },
        _ => PathBuf::from(dir),
    }
}

/// A command line as a shell would read it back, quoting only the words that need it.
pub fn shell_join(args: &[String]) -> String {
    let safe = |c: char| c.is_alphanumeric() || "@%+=:,./_-~".contains(c);
    args.iter()
        .map(|a| {
            if !a.is_empty() && a.chars().all(safe) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words of a simple command line, as the shell would split them (the reverse of
/// `shell_join`). `None` for anything more than that: lists, pipes, redirections, variables,
/// substitutions or patterns, whose meaning only the shell knows.
pub fn shell_split(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => w.push(c),
                    }
                }
            },
            '"' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '\\' => {
                            let n = chars.next()?;
                            if !matches!(n, '"' | '\\' | '$' | '`') {
                                w.push('\\');
                            }
                            w.push(n);
                        },
                        c => w.push(c),
                    }
                }
            },
            '\\' => word.get_or_insert_with(String::new).push(chars.next()?),
            ';' | '|' | '&' | '<' | '>' | '(' | ')' | '$' | '`' | '*' | '?' | '[' | '{' | '\n' => return None,
            '#' if word.is_none() => return None,
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    Some(words)
}

/// The remote user an ssh command line asks for: `-l USER`, `-o User=USER` or
/// `USER@host` / `ssh://USER@host`. Like ssh itself, the first one given wins.
pub fn ssh_user(args: &[String]) -> Option<String> {
    // Options that take an argument (from ssh(1)).
    const WITH_ARG: &[u8] = b"BbcDEeFIiJLlmOoPpQRSWw";
    let mut have_dest = false;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if arg == "--" {
            if have_dest {
                break;
            }
            return args.get(i).and_then(|d| dest_user(d));
        }
        if let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) {
            // Clustered flags; the first option with an argument takes the rest (or the next word).
            if let Some(pos) = flags.bytes().position(|c| WITH_ARG.contains(&c)) {
                let value = if pos + 1 < flags.len() {
                    flags[pos + 1..].to_string()
                } else {
                    i += 1;
                    args.get(i - 1).cloned().unwrap_or_default()
                };
                match flags.as_bytes()[pos] {
                    b'l' => return Some(value),
                    b'o' => {
                        if let Some(user) = user_option(&value) {
                            return Some(user);
                        }
                    },
                    _ => {},
                }
            }
            continue;
        }
        // Options may follow the destination; the next plain word starts the remote command.
        if have_dest {
            break;
        }
        have_dest = true;
        if let Some(user) = dest_user(arg) {
            return Some(user);
        }
    }
    None
}

fn dest_user(dest: &str) -> Option<String> {
    let dest = dest.strip_prefix("ssh://").unwrap_or(dest);
    dest.rsplit_once('@').map(|(user, _)| user.to_string()).filter(|u| !u.is_empty())
}

/// `User=root`, `User root` or `user = root` from `-o`.
fn user_option(opt: &str) -> Option<String> {
    let opt = opt.trim();
    let split = opt.find(|c: char| c == '=' || c.is_whitespace())?;
    let (key, value) = opt.split_at(split);
    if !key.eq_ignore_ascii_case("user") {
        return None;
    }
    let value = value.trim_start_matches(|c: char| c == '=' || c.is_whitespace()).trim();
    Some(value.trim_matches('"').to_string()).filter(|v| !v.is_empty())
}

pub fn process_name(pid: i32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(s.trim_end().to_string())
}

/// The user's login shell: `$SHELL`, the passwd entry or `/bin/sh`.
pub fn default_shell() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        if !sh.is_empty() {
            return sh;
        }
    }
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            if let Ok(s) = CStr::from_ptr((*pw).pw_shell).to_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    "/bin/sh".into()
}

pub fn send_hangup(pid: i32) {
    unsafe {
        libc::kill(pid, libc::SIGHUP);
    }
}

/// Wait until `fd` is readable, `cancel` is readable (or closed), or the timeout passes.
pub enum PollResult {
    Readable,
    Cancelled,
    Timeout,
    Error,
}

pub fn poll2(fd: RawFd, cancel: RawFd, timeout_ms: i32) -> PollResult {
    let mut fds = [
        libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: cancel, events: libc::POLLIN, revents: 0 },
    ];
    loop {
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout_ms) };
        if r < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return PollResult::Error;
        }
        if r == 0 {
            return PollResult::Timeout;
        }
        if fds[1].revents != 0 {
            return PollResult::Cancelled;
        }
        return PollResult::Readable;
    }
}

/// A pipe whose write end is dropped to wake up a thread polling the read end.
pub fn cancel_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return last_err();
    }
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

#[cfg(test)]
mod tests {
    use super::{shell_join, shell_split, ssh_user};

    #[test]
    fn joins_commands() {
        let args = |s: &[&str]| s.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(shell_join(&args(&["ssh", "-p", "2222", "admin@10.0.0.1"])), "ssh -p 2222 admin@10.0.0.1");
        assert_eq!(shell_join(&args(&["echo", "a b", "it's", ""])), r"echo 'a b' 'it'\''s' ''");
    }

    #[test]
    fn splits_commands() {
        let words = |s: &str| shell_split(s).map(|w| w.join("|"));
        assert_eq!(words("ssh -p 2222  admin@10.0.0.1").as_deref(), Some("ssh|-p|2222|admin@10.0.0.1"));
        assert_eq!(words(r#"ssh host 'tail -f x' "a \"b\"" c\ d ''"#).as_deref(), Some(r#"ssh|host|tail -f x|a "b"|c d|"#));
        assert_eq!(words("ssh -i ~/.ssh/k host#1").as_deref(), Some("ssh|-i|~/.ssh/k|host#1"));
        for s in ["ssh a; ls", "ssh a | x", "ssh $H", "ssh \"$H\"", "ssh a > f", "ssh 'a", "ssh *", "ssh a # b"] {
            assert_eq!(words(s), None, "{s}");
        }
        let args = ["ssh".to_string(), "it's".into(), "a b".into(), String::new()];
        assert_eq!(shell_split(&shell_join(&args)), Some(args.to_vec()));
    }

    fn user(cmd: &str) -> Option<String> {
        let args: Vec<String> = cmd.split_whitespace().map(String::from).collect();
        ssh_user(&args)
    }

    #[test]
    fn ssh_users() {
        assert_eq!(user("ssh root@server").as_deref(), Some("root"));
        assert_eq!(user("ssh -l root server").as_deref(), Some("root"));
        assert_eq!(user("ssh -lroot server").as_deref(), Some("root"));
        assert_eq!(user("ssh -oBatchMode=yes -l root server").as_deref(), Some("root"));
        assert_eq!(user("ssh -p 2222 -vl root server").as_deref(), Some("root"));
        assert_eq!(user("ssh server -l root").as_deref(), Some("root"));
        assert_eq!(user("ssh -o User=root server").as_deref(), Some("root"));
        assert_eq!(user("ssh ssh://root@server:22").as_deref(), Some("root"));
        assert_eq!(user("ssh -i id_root -J root@jump me@server").as_deref(), Some("me"));
        assert_eq!(user("ssh -l me root@server").as_deref(), Some("me"));
        assert_eq!(user("ssh server ls -l root"), None);
        assert_eq!(user("ssh server"), None);
        assert_eq!(user("ssh -p 22 server echo root@x"), None);
    }
}
