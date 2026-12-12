//! Out of the ssh login's cgroup. logind can be set to kill everything in it when the
//! connection ends (`KillUserProcesses=yes`, as KDE neon does), however detached. Like tmux,
//! the server and its terminals move to a scope of their own under the user's systemd, which
//! lives on when the user lingers or is logged in elsewhere.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::lang::tr;

/// The cgroup of process `pid`.
fn cgroup(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    text.lines().find_map(|l| l.strip_prefix("0::")).map(str::to_string)
}

/// `pid` is in the scope of a login session (`…/session-N.scope`).
pub fn in_login(pid: u32) -> bool {
    cgroup(pid)
        .is_some_and(|c| c.rsplit('/').next().is_some_and(|u| u.starts_with("session-") && u.ends_with(".scope")))
}

/// Move `pid` and its descendants in the same cgroup to a scope of their own; its name.
/// Returns once they are there.
pub fn leave_login(pid: u32) -> Result<String, String> {
    let unit = format!("zemterm-agent-{pid}.scope");
    let result = start_scope(pid, &unit);
    // systemd moves them when it runs the job, a moment after the call (and a call for a
    // scope that is being made fails).
    let start = Instant::now();
    while in_login(pid) && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    match result {
        _ if !in_login(pid) => Ok(unit),
        Ok(()) => Err(tr!("systemd did not move the processes", "systemd flyttade inte processerna").into()),
        Err(e) => Err(e),
    }
}

fn start_scope(pid: u32, unit: &str) -> Result<(), String> {
    let Some(from) = cgroup(pid) else { return Err(tr!("no cgroup", "ingen cgroup").into()) };
    let mut pids = vec![pid];
    pids.extend(descendants(pid).into_iter().filter(|&p| cgroup(p).as_deref() == Some(&from)));
    let mut cmd = Command::new("busctl");
    cmd.args([
        "--user",
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        unit,
        "fail",
        "3",
        "Description",
        "s",
        tr!("zemterm-agent: the terminals of zemterm --connect", "zemterm-agent: terminalerna för zemterm --connect"),
        "CollectMode",
        "s",
        "inactive-or-failed",
        "PIDs",
        "au",
    ])
    .arg(pids.len().to_string())
    .args(pids.iter().map(u32::to_string))
    .arg("0")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    // The user's bus, also when the login did not say where it is.
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() && std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        // SAFETY: getuid can not fail.
        cmd.env("XDG_RUNTIME_DIR", format!("/run/user/{}", unsafe { libc::getuid() }));
    }
    let mut child = cmd.spawn().map_err(|e| format!("busctl: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut e, &mut err);
                }
                return Err(format!("busctl: {}", err.trim()));
            },
            Ok(None) if start.elapsed() < Duration::from_secs(5) => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("busctl did not answer", "busctl svarade inte").into());
            },
        }
    }
}

/// All processes below `pid`.
fn descendants(pid: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(p) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{p}/stat")) else { continue };
        // After the name in parentheses (which may hold anything): state, then the parent.
        let Some(rest) = stat.rfind(')').map(|i| &stat[i + 1..]) else { continue };
        if let Some(ppid) = rest.split_whitespace().nth(1).and_then(|s| s.parse::<u32>().ok()) {
            children.entry(ppid).or_default().push(p);
        }
    }
    let mut out = Vec::new();
    let mut todo = vec![pid];
    while let Some(p) = todo.pop() {
        for &c in children.get(&p).into_iter().flatten() {
            out.push(c);
            todo.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_descendants() {
        let mut child = Command::new("sh").args(["-c", "sleep 5 & wait"]).spawn().unwrap();
        thread::sleep(Duration::from_millis(100));
        let found = descendants(std::process::id());
        assert!(found.contains(&child.id()));
        assert!(found.len() >= 2, "sh and its sleep: {found:?}");
        let _ = child.kill();
        let _ = child.wait();
    }
}
