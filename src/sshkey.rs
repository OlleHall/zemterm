//! Tab groups with several ssh connections: unlock the ssh key once.
//!
//! When the ssh agent holds no key yet (typically after a reboot, when ssh adds the key on
//! first use with AddKeysToAgent), every ssh of a group would ask for the passphrase. Instead
//! the first ssh tab connects alone and the others wait until its key is in the agent.
//!
//! The agent asked is the one that ssh uses, read from its environment: the shell's startup
//! files may give it another SSH_AUTH_SOCK than zemterm has.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopProxy;

use crate::pty;
use crate::session::UserEvent;

/// How often the agent is asked while tabs wait.
const POLL: Duration = Duration::from_millis(250);
/// Time limit for `ssh-add -l` and `ssh -G`, which normally answer at once.
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    /// The agent holds keys.
    Keys,
    /// An agent without keys.
    Empty,
    /// No agent (or it does not answer).
    Missing,
}

/// What the ssh agent at `socket` holds.
fn agent_at(socket: &OsStr) -> Agent {
    let mut cmd = Command::new("ssh-add");
    cmd.arg("-l").env("SSH_AUTH_SOCK", socket).stdout(Stdio::null());
    match run(cmd).and_then(|(code, _)| code) {
        Some(0) => Agent::Keys,
        Some(1) => Agent::Empty,
        _ => Agent::Missing,
    }
}

/// Whether `command` runs ssh (a tab group command, as typed into the shell).
pub fn is_ssh(command: &str) -> bool {
    pty::shell_split(command.trim())
        .and_then(|w| w.into_iter().next())
        .is_some_and(|p| Path::new(&p).file_name().is_some_and(|n| n == "ssh"))
}

/// Whether the ssh of `command` puts the key in the agent once it is unlocked
/// (AddKeysToAgent): only then is there something for the other tabs to wait for.
fn adds_keys(command: &str) -> bool {
    let Some(words) = pty::shell_split(command.trim()) else { return false };
    let Some((program, args)) = words.split_first() else { return false };
    // Prints the configuration for these arguments without connecting.
    let mut cmd = Command::new(program);
    cmd.arg("-G").args(args).stdout(Stdio::piped());
    let Some((Some(0), out)) = run(cmd) else { return false };
    out.lines().find_map(|l| l.strip_prefix("addkeystoagent ")).is_some_and(|v| !matches!(v.trim(), "no" | "false"))
}

/// The agent of the ssh running in the terminal of `shell` (the shell's pid); `None` while
/// no ssh runs there.
fn agent_of(shell: i32) -> Option<Agent> {
    let job = pty::terminal_pgrp(shell).filter(|&p| p != shell)?;
    let ssh = pty::job_process(job, "ssh")?;
    Some(match pty::process_env(ssh, "SSH_AUTH_SOCK") {
        Some(socket) if !socket.is_empty() => agent_at(&socket),
        _ => Agent::Missing,
    })
}

/// Ask the agent of the ssh in the terminal of `shell` until it has a key, telling the UI
/// each time (`UserEvent::SshKey`), which also decides when to stop waiting otherwise.
pub fn watch(token: u64, command: String, shell: i32, stop: Arc<AtomicBool>, proxy: EventLoopProxy<UserEvent>) {
    let fallback = proxy.clone();
    let spawned = thread::Builder::new().name("ssh-key".into()).spawn(move || {
        // Even ssh -G can block on configuration lookups. The leader starts immediately.
        if !adds_keys(&command) {
            let _ = proxy.send_event(UserEvent::SshKey(token, Some(Agent::Missing)));
            return;
        }
        loop {
            thread::sleep(POLL);
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let found = agent_of(shell);
            let done = matches!(found, Some(Agent::Keys | Agent::Missing));
            if proxy.send_event(UserEvent::SshKey(token, found)).is_err() || done {
                break;
            }
        }
    });
    if spawned.is_err() {
        let _ = fallback.send_event(UserEvent::SshKey(token, Some(Agent::Missing)));
    }
}

/// Run a command without a terminal; its exit code and output (when piped).
fn run(mut cmd: Command) -> Option<(Option<i32>, String)> {
    let mut child = cmd.stdin(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            },
        }
    };
    let mut out = String::new();
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut out);
    }
    Some((status.code(), out))
}
