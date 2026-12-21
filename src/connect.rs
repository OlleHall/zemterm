use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::actions::Action;
use crate::config::TabGroup;
use crate::lang::{tr, trf};
use crate::menu::MenuItem;
use crate::session::{Session, SessionId};
use crate::window::TermWindow;
use crate::{App, Connect, agent, lang, proto, remote};

pub(super) enum Restore {
    /// Only the implicit first shell can give way to a restored window.
    All { placeholder: Option<SessionId> },
    /// An explicit --group may only resume that group.
    Group,
}

fn same_titles(group: &TabGroup, layout: &proto::WindowMeta) -> bool {
    group.tabs.len() == layout.tabs.len()
        && group.tabs.iter().zip(&layout.tabs).all(|(tab, saved)| tab.name.trim() == saved.group)
}

/// Agents store tab titles but not the group name or startup commands. Keep
/// the terminal IDs of the last launch locally, keyed by destination and
/// group. A changed group must run its new commands in fresh terminals.
struct GroupCache {
    file: PathBuf,
    version: String,
}

impl GroupCache {
    fn new(target: &agent::Target, group: &TabGroup) -> Option<Self> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))?;
        let key = agent::fingerprint(&serde_json::to_vec(&(&target.host, &group.name)).ok()?);
        let version = agent::fingerprint(&serde_json::to_vec(group).ok()?);
        Some(Self { file: base.join("zemterm/groups").join(key), version })
    }

    fn read(&self) -> Option<(String, Vec<u32>)> {
        serde_json::from_slice(&fs::read(&self.file).ok()?).ok()
    }

    fn remember(&self, ids: &[u32]) -> std::io::Result<()> {
        let tmp = self.file.with_extension(std::process::id().to_string());
        fs::create_dir_all(self.file.parent().unwrap())?;
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        let data = serde_json::to_vec(&(&self.version, ids))?;
        let result = f.write_all(&data).and_then(|_| fs::rename(&tmp, &self.file));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

impl App {
    /// The connection to the agent of a --connect host, connecting (again) when needed.
    pub(super) fn agent_client(&mut self) -> Option<Arc<agent::Client>> {
        let c = self.connect.as_mut()?;
        if c.plain.is_some() {
            return None;
        }
        if let Some(client) = c.client.as_ref().filter(|c| !c.is_dead()) {
            return Some(client.clone());
        }
        c.generation += 1;
        c.ready = false;
        c.sent_layout = None;
        // Only wait with new tabs when restoring windows from the host.
        let hold = c.restore.is_some();
        let client =
            agent::Client::connect(&c.target, c.generation, self.config.scrollback_lines, hold, self.proxy.clone());
        c.client = Some(client.clone());
        let notice = trf!("Connecting to {}…", "Ansluter till {}…", c.target.label);
        for win in self.windows.values_mut() {
            win.show_osd_for(notice.clone(), Duration::from_secs(60));
        }
        Some(client)
    }

    pub(super) fn on_agent_event(&mut self, el: &ActiveEventLoop, generation: u64, ev: agent::Event) {
        let Some(c) = self.connect.as_mut() else { return };
        if c.generation != generation {
            return;
        }
        let label = c.target.label.clone();
        match ev {
            agent::Event::Encoding(id, name) => {
                if let Some((wid, index)) = self.find_session(id) {
                    self.windows.get_mut(&wid).unwrap().tabs[index].restore_encoding(&name, &self.config.encoding);
                }
            },
            agent::Event::Status(text) => {
                for win in self.windows.values_mut() {
                    win.show_osd_for(text.clone(), Duration::from_secs(60));
                }
            },
            agent::Event::State(windows) => {
                let first = !c.ready;
                c.ready = true;
                c.host_windows = windows;
                if first {
                    for win in self.windows.values_mut() {
                        win.hide_osd();
                    }
                }
                if let Some(restore) = c.restore.take() {
                    self.restore_windows(el, restore);
                }
                self.refresh_menus();
            },
            agent::Event::Taken { session, by } => {
                let Some((wid, idx)) = self.find_session(session) else { return };
                // Moved to another window on this computer: it is gone from here (the
                // terminal is not ended, the connection already forgot it). The window goes
                // with its last tab.
                if !by.is_empty() && by == agent::local_name() {
                    self.close_tab(el, wid, idx);
                    return;
                }
                let win = self.windows.get_mut(&wid).unwrap();
                let tab = &mut win.tabs[idx];
                tab.hold(&trf!(
                    "\x1b[0;1m[The tab is now shown on {by}]\x1b[0m  Enter: take it back   Esc: close the tab here\x1b[?25l",
                    "\x1b[0;1m[Fliken visas nu på {by}]\x1b[0m  Enter: hämta tillbaka   Esc: stäng fliken här\x1b[?25l"
                ));
                tab.lost = true;
                win.window.request_redraw();
            },
            agent::Event::Plain(why) => {
                c.plain = Some(why.clone());
                c.client = None;
                c.restore = None;
                // Start the tabs again, now with ssh.
                let tabs: Vec<(WindowId, usize)> = self
                    .windows
                    .iter()
                    .flat_map(|(wid, w)| {
                        w.tabs.iter().enumerate().filter(|(_, t)| t.agent().is_some()).map(move |(i, _)| (*wid, i))
                    })
                    .collect();
                for (wid, idx) in tabs {
                    self.reconnect(wid, idx);
                }
                for win in self.windows.values_mut() {
                    win.show_osd_for(
                        trf!(
                            "zemterm-agent cannot be used on {label}:\n{why}\nThe tabs run plain ssh",
                            "zemterm-agent kan inte användas på {label}:\n{why}\nFlikarna körs med vanlig ssh"
                        ),
                        Duration::from_secs(6),
                    );
                }
            },
            agent::Event::Lost(why) => {
                let message = trf!(
                    "\x1b[0;1m[The connection to {label} was lost: {why}]\x1b[0m  Enter: connect again   Esc: close the tab here\x1b[?25l",
                    "\x1b[0;1m[Anslutningen till {label} bröts: {why}]\x1b[0m  Enter: anslut igen   Esc: stäng fliken här\x1b[?25l"
                );
                for win in self.windows.values_mut() {
                    win.hide_osd();
                    let mut changed = false;
                    for tab in &mut win.tabs {
                        if !tab.held && tab.agent().is_some_and(|a| a.generation == generation) {
                            tab.hold(&message);
                            tab.lost = true;
                            changed = true;
                        }
                    }
                    if changed {
                        win.window.request_redraw();
                    }
                }
            },
        }
    }

    /// Connect again and start new shells in every tab whose connection broke.
    pub(super) fn reconnect_lost(&mut self) {
        let tabs: Vec<(WindowId, usize)> = self
            .windows
            .iter()
            .flat_map(|(wid, w)| w.tabs.iter().enumerate().filter(|(_, t)| t.lost).map(move |(i, _)| (*wid, i)))
            .collect();
        for (wid, idx) in tabs {
            self.reconnect(wid, idx);
        }
    }

    /// The first connection is up. Discard queued opens and startup commands
    /// only for tabs replaced by existing terminals on the host.
    fn restore_windows(&mut self, el: &ActiveEventLoop, restore: Restore) {
        let Some(c) = self.connect.as_ref() else { return };
        let Some(client) = c.client.clone() else { return };
        let (reuse, keep) = match restore {
            Restore::Group => {
                let Some((wid, layout)) = self.detached_group(c) else {
                    client.release(&[]);
                    return;
                };
                (Some(wid), vec![layout.clone()])
            },
            Restore::All { placeholder } => {
                let keep: Vec<_> = c
                    .host_windows
                    .iter()
                    .filter(|w| w.owner == proto::Owner::Nobody)
                    .map(|w| w.layout.clone())
                    .collect();
                let reuse = placeholder
                    .and_then(|id| self.find_session(id))
                    .map(|(wid, _)| wid)
                    .filter(|wid| !keep.is_empty() && self.windows[wid].tabs.len() == 1);
                (reuse, keep)
            },
        };
        let given_up: Vec<SessionId> =
            reuse.map(|wid| self.windows[&wid].tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        client.release(&given_up);
        let mut keep = keep.into_iter();
        if let Some(wid) = reuse {
            let first = keep.next().unwrap();
            self.fill_window(el, wid, &first, true);
        }
        for layout in keep {
            if let Some(wid) = self.new_window(el) {
                self.fill_window(el, wid, &layout, false);
            }
        }
    }

    fn detached_group<'a>(&self, c: &'a Connect) -> Option<(WindowId, &'a proto::WindowMeta)> {
        let win = self.windows.values().find(|w| w.seq == 1)?;
        let (name, _) = win.tabs.first()?.group_origin.as_ref()?;
        let group = &self.config.groups[self.config.find_group(name)?];
        // The user may already have edited the tabs while ssh connected.
        if win.tabs.len() != group.tabs.len()
            || !win
                .tabs
                .iter()
                .enumerate()
                .all(|(i, tab)| tab.group_origin.as_ref().is_some_and(|(g, j)| g == name && *j == i))
        {
            return None;
        }
        let cache = GroupCache::new(&c.target, group);
        let saved = cache.as_ref().and_then(GroupCache::read);
        let mut detached = c.host_windows.iter().filter(|w| w.owner == proto::Owner::Nobody).map(|w| &w.layout);
        if let (Some(cache), Some((last, ids))) = (&cache, &saved)
            && *last == cache.version
            && ids.len() == group.tabs.len()
            && let Some(layout) = detached.find(|w| w.tabs.iter().map(|t| t.id).eq(ids.iter().copied()))
        {
            return Some((win.window.id(), layout));
        }
        let found = if saved.is_none() && group.tabs.iter().any(|t| !t.name.trim().is_empty()) {
            // Older clients have no ID record. Only use unambiguous group
            // titles, never a tab count or a title provided by a program.
            let mut matching = detached.filter(|w| same_titles(group, w));
            matching.next().filter(|w| {
                matching.next().is_none() && self.config.groups.iter().filter(|g| same_titles(g, w)).count() == 1
            })
        } else {
            None
        };
        if let Some(cache) = cache {
            let ids: Vec<_> = match found {
                Some(layout) => layout.tabs.iter().map(|t| t.id).collect(),
                None => win.tabs.iter().filter_map(|t| t.remote).collect(),
            };
            let _ = cache.remember(&ids);
        }
        Some((win.window.id(), found?))
    }

    /// Show the terminals of a window of the host in window `wid` (instead of its tabs, with
    /// `replace`).
    fn fill_window(&mut self, el: &ActiveEventLoop, wid: WindowId, layout: &proto::WindowMeta, replace: bool) {
        let mut tabs = Vec::new();
        for t in &layout.tabs {
            let Some(mut s) = self.spawn_attached(wid, t.id, None) else { continue };
            s.custom_title = Some(t.custom.clone()).filter(|n| !n.is_empty());
            s.group_title = Some(t.group.clone()).filter(|n| !n.is_empty());
            tabs.push(s);
        }
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if replace {
            win.tabs = tabs;
        } else {
            win.tabs.extend(tabs);
        }
        if win.tabs.is_empty() {
            self.close_window(el, wid);
            return;
        }
        win.active = (layout.active as usize).min(win.tabs.len() - 1);
        win.relayout(&self.config, &mut self.fonts);
        win.update_title();
        win.window.request_redraw();
    }

    /// Show the host's window that has terminal `first` in a new window here (taking it from
    /// another computer that shows it).
    pub(super) fn open_host_window(&mut self, el: &ActiveEventLoop, first: u32) {
        let Some(c) = &self.connect else { return };
        let Some(w) = c.host_windows.iter().find(|w| w.layout.tabs.iter().any(|t| t.id == first)).cloned() else {
            return;
        };
        if let Some(wid) = self.new_window(el) {
            self.fill_window(el, wid, &w.layout, false);
        }
    }

    /// The windows of the host that are not shown here, for the menu.
    pub(super) fn host_window_items(&self) -> Vec<MenuItem> {
        let Some(c) = self.connect.as_ref().filter(|c| c.plain.is_none()) else { return Vec::new() };
        c.host_windows
            .iter()
            .filter(|w| w.owner != proto::Owner::Here && !w.layout.tabs.is_empty())
            .map(|w| {
                let mut titles: Vec<String> = w.titles.iter().filter(|t| !t.is_empty()).cloned().collect();
                if titles.len() > 4 {
                    titles.truncate(4);
                    titles.push("…".into());
                }
                let mut label = format!("{}: {}", lang::tabs(w.layout.tabs.len()), titles.join(", "));
                if let proto::Owner::Elsewhere(name) = &w.owner {
                    let name = if name.is_empty() { tr!("another computer", "en annan dator") } else { name };
                    label.push_str(&trf!(" (shown on {name})", " (visas på {name})"));
                }
                MenuItem::action(label, Action::OpenHostWindow(w.layout.tabs[0].id))
            })
            .collect()
    }

    /// Tell the agent which windows are shown here when that changed, so that it knows what
    /// to give back after a closed window or a lost connection.
    pub(super) fn sync_layout(&mut self) {
        let Some(c) = self.connect.as_mut() else { return };
        let Some(client) = c.client.clone().filter(|cl| c.ready && !cl.is_dead()) else { return };
        let mut windows: Vec<&TermWindow> = self.windows.values().collect();
        windows.sort_by_key(|w| w.seq);
        let layout: Vec<proto::WindowMeta> = windows
            .into_iter()
            .filter_map(|w| {
                let mut active = 0;
                let mut tabs = Vec::new();
                for (i, t) in w.tabs.iter().enumerate() {
                    let here = !t.lost && t.agent().is_some_and(|a| a.generation == client.generation);
                    let Some(id) = t.remote.filter(|_| here) else { continue };
                    if i <= w.active {
                        active = tabs.len();
                    }
                    tabs.push(proto::TabMeta {
                        id,
                        custom: t.custom_title.clone().unwrap_or_default(),
                        group: t.group_title.clone().unwrap_or_default(),
                    });
                }
                (!tabs.is_empty()).then_some(proto::WindowMeta { tabs, active: active as u32 })
            })
            .collect();
        if c.sent_layout.as_ref() != Some(&layout) {
            client.layout(layout.clone());
            c.sent_layout = Some(layout);
        }
    }

    /// Start `zemterm --connect` for host number `i` as a process of its own.
    pub(super) fn open_remote_window(&mut self, i: usize) {
        let Some(host) = self.config.remotes.get(i) else { return };
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("zemterm"));
        match std::process::Command::new(exe)
            .arg(format!("--connect={}", host.label()))
            .stdin(std::process::Stdio::null())
            .spawn()
        {
            // Reaped when it exits, so that it does not linger as a zombie.
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            },
            Err(err) => eprintln!(
                "{}",
                trf!("zemterm: could not start a new window: {err}", "zemterm: kunde inte starta nytt fönster: {err}",)
            ),
        }
    }

    fn spawn_remote(&mut self, wid: WindowId, launch: remote::Launch) -> Option<Session> {
        let cwd = self.windows.get(&wid).and_then(|w| w.active_tab()).and_then(Session::cwd);
        let mut session = self.spawn_session(wid, cwd, Some(launch.command.clone()))?;
        session.set_prog_title(Some(launch.title.clone()));
        session.launch = Some(launch);
        Some(session)
    }

    pub(super) fn open_remote(&mut self, wid: WindowId, host: usize, target: remote::Target) {
        let Some(host) = self.config.remotes.get(host) else { return };
        let launch = remote::Launch::new(host, &target);
        if let Some(session) = self.spawn_remote(wid, launch) {
            self.insert_tab(wid, session);
        }
    }

    /// Run a failed remote tab's command again in the same place. On a --connect host also
    /// a tab whose connection broke: a new shell in the directory it was in.
    pub(super) fn reconnect(&mut self, wid: WindowId, idx: usize) {
        let Some(tab) = self.windows.get(&wid).and_then(|w| w.tabs.get(idx)) else { return };
        let (launch, cwd, remote) = (tab.launch.clone(), tab.cwd(), tab.remote);
        let names = (tab.custom_title.clone(), tab.group_title.clone());
        let plain = self.connect.as_ref().is_some_and(|c| c.plain.is_some());
        let command = tab.initial_command.clone();
        let startup = tab.group_command.clone();
        let session = match launch {
            Some(l) => self.spawn_remote(wid, l),
            // The terminal on the host is still there (or a shell starts where it was).
            None if self.connect.is_some() => match remote.filter(|_| !plain) {
                Some(r) => self.spawn_attached(wid, r, cwd),
                None => self.spawn_session(wid, cwd, command),
            },
            None => None,
        };
        let Some(mut session) = session else { return };
        (session.custom_title, session.group_title) = names;
        if plain && let Some(cmd) = startup {
            session.set_startup(cmd);
        }
        let Some(win) = self.windows.get_mut(&wid) else { return };
        if idx < win.tabs.len() {
            win.tabs[idx] = session;
            win.relayout(&self.config, &mut self.fonts);
            win.update_title();
            win.window.request_redraw();
        }
    }

    pub(super) fn fetch_remote(&mut self, host: usize) {
        // On a --connect host, ssh runs there.
        let via = self.connect.as_ref().filter(|c| c.plain.is_none()).and_then(|c| c.client.clone());
        if let Some(host) = self.config.remotes.get(host) {
            self.remotes.refresh(host, &self.proxy, via);
        }
    }
}
