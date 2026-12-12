//! Remote tabs: ssh to a configured host, optionally attaching one of its tmux sessions.
//! The sessions are listed with a non-interactive ssh when the host's submenu opens.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopProxy;

use crate::actions::Action;
use crate::agent;
use crate::config::RemoteHost;
use crate::lang::{self, tr, trf};
use crate::menu::MenuItem;
use crate::session::UserEvent;

/// What a remote tab runs on the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A login shell.
    Shell,
    /// `tmux new-session`.
    NewTmux,
    /// `tmux attach-session` to the named session.
    Tmux(String),
}

/// How a remote tab was started, so that it can connect again.
#[derive(Clone, Debug)]
pub struct Launch {
    pub command: Vec<String>,
    pub title: String,
}

impl Launch {
    pub fn new(host: &RemoteHost, target: &Target) -> Launch {
        Launch { command: tab_command(host, target), title: tab_title(host, target) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TmuxSession {
    pub name: String,
    pub windows: u32,
    pub attached: bool,
}

/// A host's tmux sessions, or why they could not be listed.
pub type Listing = Result<Vec<TmuxSession>, String>;

/// How long a listing is shown without asking the host again.
const FRESH: Duration = Duration::from_secs(10);
/// Give up on a host that accepted the connection but never answers.
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
const LIST_FORMAT: &str = "#{session_attached} #{session_windows} #{session_name}";

/// Cache key: the same destination and options reach the same sessions.
pub fn key(host: &RemoteHost) -> String {
    format!("{} {}", host.host.trim(), host.ssh_args.trim())
}

fn ssh(host: &RemoteHost, opts: &[&str]) -> Vec<String> {
    // ssh uses the first value given for an option, so ours come before the user's.
    let mut cmd = vec!["ssh".to_string()];
    cmd.extend(opts.iter().map(|o| o.to_string()));
    cmd.extend(host.ssh_args.split_whitespace().map(str::to_string));
    cmd
}

/// Command line for a tab connected to `host`.
pub fn tab_command(host: &RemoteHost, target: &Target) -> Vec<String> {
    let remote = match target {
        Target::Shell => None,
        Target::NewTmux => Some("tmux new-session".to_string()),
        Target::Tmux(name) => Some(format!("tmux attach-session -t {}", shell_quote(&format!("={name}")))),
    };
    let mut cmd = ssh(host, if remote.is_some() { &["-t"] } else { &[] });
    cmd.push(host.host.trim().to_string());
    cmd.extend(remote);
    cmd
}

/// A tab of a `--connect` host that can not use the agent: plain ssh, with the command (if
/// any) run on the host.
pub fn plain_command(host: &RemoteHost, command: Option<&[String]>) -> Vec<String> {
    let remote =
        command.filter(|c| !c.is_empty()).map(|c| c.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" "));
    let mut cmd = ssh(host, if remote.is_some() { &["-t"] } else { &[] });
    cmd.push(host.host.trim().to_string());
    cmd.extend(remote);
    cmd
}

pub fn tab_title(host: &RemoteHost, target: &Target) -> String {
    match target {
        Target::Shell => host.label().to_string(),
        Target::NewTmux => format!("{}: tmux", host.label()),
        Target::Tmux(name) => format!("{}: {name}", host.label()),
    }
}

/// Quote for the POSIX shell that runs ssh's remote command.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// List the tmux sessions on `host`. Blocks, so it runs on its own thread. In the window of a
/// `--connect` host, ssh runs there.
fn list_sessions(host: &RemoteHost, via: Option<&agent::Client>) -> Listing {
    let mut cmd = ssh(host, &["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"]);
    cmd.push(host.host.trim().to_string());
    cmd.push(format!("tmux list-sessions -F {}", shell_quote(LIST_FORMAT)));
    let (code, out, err) = match via {
        Some(client) => {
            let (code, out, err) = client.run(cmd, LIST_TIMEOUT)?;
            if code.is_none() {
                return Err(tr!("the server does not answer", "servern svarar inte").into());
            }
            (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
        },
        None => run_local(&cmd)?,
    };
    match code {
        Some(0) => Ok(parse_sessions(&out)),
        // tmux exits with an error when its server is not running, i.e. there are no sessions.
        _ if err.contains("no server running") || err.contains("error connecting to") => Ok(Vec::new()),
        Some(127) => Err(tr!("tmux is not installed on the server", "tmux finns inte på servern").into()),
        code => Err(err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| trf!("ssh exited with code {}", "ssh avslutades med kod {}", code.unwrap_or(-1)))),
    }
}

fn run_local(cmd: &[String]) -> Result<(Option<i32>, String, String), String> {
    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| trf!("could not start ssh: {e}", "kunde inte starta ssh: {e}"))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < LIST_TIMEOUT => thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("the server does not answer", "servern svarar inte").into());
            },
            Err(e) => return Err(e.to_string()),
        }
    };
    let (mut out, mut err) = (String::new(), String::new());
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut out);
    }
    if let Some(mut s) = child.stderr.take() {
        let _ = s.read_to_string(&mut err);
    }
    Ok((status.code(), out, err))
}

fn parse_sessions(out: &str) -> Vec<TmuxSession> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let attached: u32 = parts.next()?.parse().ok()?;
            let windows = parts.next()?.parse().ok()?;
            let name = parts.next().filter(|n| !n.is_empty())?.to_string();
            Some(TmuxSession { name, windows, attached: attached > 0 })
        })
        .collect()
}

#[derive(Default)]
struct Entry {
    listing: Option<Listing>,
    fetched: Option<Instant>,
    pending: bool,
}

/// The latest session listing per host.
#[derive(Default)]
pub struct Cache {
    entries: HashMap<String, Entry>,
}

impl Cache {
    /// Ask the host again unless a request is running or the listing is fresh. The answer
    /// arrives as `UserEvent::RemoteSessions`.
    pub fn refresh(&mut self, host: &RemoteHost, proxy: &EventLoopProxy<UserEvent>, via: Option<Arc<agent::Client>>) {
        if host.host.trim().is_empty() {
            return;
        }
        let key = key(host);
        let entry = self.entries.entry(key.clone()).or_default();
        if entry.pending || entry.fetched.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        entry.pending = true;
        let (host, proxy, k) = (host.clone(), proxy.clone(), key.clone());
        let spawned = thread::Builder::new().name("tmux-list".into()).spawn(move || {
            let listing = list_sessions(&host, via.as_deref());
            let _ = proxy.send_event(UserEvent::RemoteSessions(k, listing));
        });
        if let Err(e) = spawned {
            self.store(&key, Err(e.to_string()));
        }
    }

    pub fn store(&mut self, key: &str, listing: Listing) {
        let entry = self.entries.entry(key.to_string()).or_default();
        entry.listing = Some(listing);
        entry.fetched = Some(Instant::now());
        entry.pending = false;
    }

    fn get(&self, host: &RemoteHost) -> Option<&Entry> {
        self.entries.get(&key(host))
    }
}

/// Submenu for host number `i`: a plain login, then its tmux sessions.
fn host_items(i: usize, host: &RemoteHost, cache: &Cache) -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action(tr!("Log In with ssh", "Logga in med ssh"), Action::OpenRemote(i, Target::Shell)),
        MenuItem::action(tr!("New Window", "Nytt fönster"), Action::OpenRemoteWindow(i)),
        MenuItem::separator(),
    ];
    let entry = cache.get(host);
    match entry.and_then(|e| e.listing.as_ref()) {
        Some(Ok(sessions)) => {
            if sessions.is_empty() {
                items.push(MenuItem::header(tr!("No tmux sessions", "Inga tmux-sessioner")));
            }
            items.extend(sessions.iter().map(|s| {
                let mut detail = match (lang::swedish(), s.windows) {
                    (true, n) => format!("{n} fönster"),
                    (false, 1) => "1 window".to_string(),
                    (false, n) => format!("{n} windows"),
                };
                if s.attached {
                    detail.push_str(tr!(", attached", ", ansluten"));
                }
                MenuItem::action(format!("tmux: {}", s.name), Action::OpenRemote(i, Target::Tmux(s.name.clone())))
                    .shortcut(Some(detail))
            }));
            items.push(MenuItem::action(
                tr!("New tmux Session", "Ny tmux-session"),
                Action::OpenRemote(i, Target::NewTmux),
            ));
        },
        Some(Err(e)) => {
            // Kept short so that the submenu still fits beside its parent.
            let e = e.strip_prefix("ssh: ").unwrap_or(e);
            let mut msg: String = e.chars().take(50).collect();
            if msg.chars().count() < e.chars().count() {
                msg.push('…');
            }
            items.push(MenuItem::header(msg));
        },
        None => items.push(MenuItem::header(tr!("Fetching tmux sessions…", "Hämtar tmux-sessioner…"))),
    }
    items
}

/// One submenu per configured host, then the entry that opens the host list dialog.
pub fn hosts_menu(hosts: &[RemoteHost], cache: &Cache) -> Vec<MenuItem> {
    let mut items: Vec<MenuItem> = hosts
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.host.trim().is_empty())
        .map(|(i, h)| MenuItem::submenu(h.label(), host_items(i, h, cache)).on_open(Action::FetchRemote(i)))
        .collect();
    if !items.is_empty() {
        items.push(MenuItem::separator());
    }
    let manage = if items.is_empty() {
        tr!("Add Remote Connection…", "Lägg till fjärranslutning…")
    } else {
        tr!("Manage Remote Connections…", "Hantera fjärranslutningar…")
    };
    items.push(MenuItem::action(manage, Action::ManageRemotes));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(dest: &str, args: &str) -> RemoteHost {
        RemoteHost { name: String::new(), host: dest.into(), ssh_args: args.into() }
    }

    #[test]
    fn builds_commands() {
        let h = host("root@janeway", "-p 2222");
        assert_eq!(tab_command(&h, &Target::Shell), ["ssh", "-p", "2222", "root@janeway"]);
        assert_eq!(
            tab_command(&h, &Target::Tmux("it's".into())),
            ["ssh", "-t", "-p", "2222", "root@janeway", r"tmux attach-session -t '=it'\''s'"]
        );
        assert_eq!(tab_title(&h, &Target::Tmux("main".into())), "root@janeway: main");
        assert_eq!(plain_command(&h, None), ["ssh", "-p", "2222", "root@janeway"]);
        assert_eq!(
            plain_command(&h, Some(&["vim".into(), "a b".into()])),
            ["ssh", "-t", "-p", "2222", "root@janeway", "'vim' 'a b'"]
        );
    }

    #[test]
    fn parses_sessions() {
        let out = "0 3 main\n1 1 two words\nbogus\n";
        assert_eq!(
            parse_sessions(out),
            [
                TmuxSession { name: "main".into(), windows: 3, attached: false },
                TmuxSession { name: "two words".into(), windows: 1, attached: true },
            ]
        );
    }
}
