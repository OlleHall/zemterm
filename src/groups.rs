use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use winit::window::WindowId;

use crate::actions::Action;
use crate::config::{Config, GroupTab, TabGroup};
use crate::dialog::{Dialog, GroupDialog};
use crate::lang::{tr, trf};
use crate::menu::MenuItem;
use crate::session::SessionId;
use crate::{App, KeyWait, lang, pty, sshkey};

impl Config {
    pub(super) fn find_group(&self, name: &str) -> Option<usize> {
        let name = name.trim();
        let groups = &self.groups;
        groups
            .iter()
            .position(|g| g.name == name)
            .or_else(|| groups.iter().position(|g| g.name.eq_ignore_ascii_case(name)))
    }
}

impl App {
    /// Add the tabs of tab group `i` to the window and show the first of them. Returns how
    /// many were opened.
    pub(super) fn open_group(&mut self, wid: WindowId, i: usize) -> usize {
        let Some(group) = self.config.groups.get(i).cloned() else { return 0 };
        let Some(first) = self.windows.get(&wid).map(|w| w.tabs.len()) else { return 0 };
        // On a --connect host the agent knows what "~" is there.
        let on_host = self.connect.as_ref().is_some_and(|c| c.plain.is_none());
        // Several ssh connections: the first one goes ahead and the others wait until it is
        // known whether its key is in the agent, and if not until it is, so that the
        // passphrase is asked for once. Only when ssh adds keys to the agent, and here only
        // (on a --connect host they run there).
        let ssh: Vec<usize> = (0..group.tabs.len()).filter(|&i| sshkey::is_ssh(&group.tabs[i].command)).collect();
        let unlock = self.connect.is_none() && ssh.len() > 1;
        let (mut leader, mut waiting) = (None, Vec::new());
        let mut opened = 0;
        for (i, tab) in group.tabs.iter().enumerate() {
            let dir = match tab.dir.trim() {
                "" => "~",
                d => d,
            };
            let cwd = if on_host { PathBuf::from(dir) } else { pty::expand_home(dir) };
            let Some(mut session) = self.spawn_session(wid, Some(cwd), None) else { continue };
            session.group_origin = Some((group.name.clone(), i));
            if !tab.name.trim().is_empty() {
                session.group_title = Some(tab.name.trim().to_string());
            }
            if !tab.command.trim().is_empty() {
                session.set_startup(tab.command.trim().to_string());
            }
            let Some(win) = self.windows.get_mut(&wid) else { break };
            if unlock && ssh.contains(&i) {
                if leader.is_none() {
                    let name = if tab.name.trim().is_empty() { tab.command.trim() } else { tab.name.trim() };
                    leader = Some((session.id, session.pid(), name.to_string(), tab.command.clone()));
                } else {
                    session.key_wait = true;
                    waiting.push(session.id);
                }
            }
            win.tabs.push(session);
            opened += 1;
        }
        if let Some((leader, shell, leader_name, command)) = leader
            && !waiting.is_empty()
        {
            self.key_wait_token += 1;
            let stop = Arc::new(AtomicBool::new(false));
            sshkey::watch(self.key_wait_token, command, shell, stop.clone(), self.proxy.clone());
            self.key_waits.push(KeyWait {
                token: self.key_wait_token,
                leader,
                leader_name,
                waiting,
                told: false,
                stop,
            });
        } else {
            // Nobody to wait for after all (a tab could not be started).
            for id in waiting {
                if let Some((w, i)) = self.find_session(id) {
                    self.windows.get_mut(&w).unwrap().tabs[i].key_wait = false;
                }
            }
        }
        if opened > 0
            && let Some(win) = self.windows.get_mut(&wid)
        {
            win.active = first;
            win.relayout(&self.config, &mut self.fonts);
            win.update_title();
            win.window.request_redraw();
        }
        opened
    }

    /// The agent of the first ssh of a tab group was asked for its key: let the waiting tabs
    /// connect once it is there (or there is no agent), or once that ssh is done without it
    /// (wrong passphrase, Ctrl+C, tab closed). Until then they say what they wait for, and
    /// the tab that asks for the passphrase is shown.
    pub(super) fn on_ssh_key(&mut self, token: u64, found: Option<sshkey::Agent>) {
        let Some(i) = self.key_waits.iter().position(|w| w.token == token) else { return };
        let w = &self.key_waits[i];
        let leader = self.find_session(w.leader);
        let leader_done = leader.is_none_or(|(wid, t)| self.windows[&wid].tabs[t].startup_ended());
        match found {
            Some(sshkey::Agent::Keys | sshkey::Agent::Missing) => {},
            _ if leader_done => {},
            Some(sshkey::Agent::Empty) if !w.told => {
                let message = trf!(
                    "zemterm: waiting for the ssh key to be unlocked in the tab {}; Enter connects now",
                    "zemterm: väntar på att ssh-nyckeln låses upp i fliken {}; Enter ansluter direkt",
                    w.leader_name
                );
                for &id in &w.waiting {
                    if let Some((wid, t)) = self.find_session(id) {
                        self.windows[&wid].tabs[t].note(&message);
                    }
                }
                if let Some((wid, t)) = leader {
                    let win = self.windows.get_mut(&wid).unwrap();
                    win.active = t;
                    win.update_title();
                    win.window.request_redraw();
                }
                self.key_waits[i].told = true;
                return;
            },
            _ => return,
        }
        let w = self.key_waits.remove(i);
        w.stop.store(true, Ordering::Relaxed);
        for id in w.waiting {
            self.stop_key_wait(id);
        }
    }

    /// Let a tab waiting for the ssh key type its command.
    pub(super) fn stop_key_wait(&mut self, id: SessionId) {
        if let Some((wid, i)) = self.find_session(id) {
            let win = self.windows.get_mut(&wid).unwrap();
            win.tabs[i].key_wait = false;
            win.window.request_redraw();
        }
        for w in &mut self.key_waits {
            w.waiting.retain(|&t| t != id);
            if w.waiting.is_empty() {
                w.stop.store(true, Ordering::Relaxed);
            }
        }
        self.key_waits.retain(|w| !w.waiting.is_empty());
    }

    /// A tab group of the window's tabs: their names, what runs in them and where; then the
    /// group dialog to name it.
    pub(super) fn save_tabs_as_group(&mut self, wid: WindowId) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let tabs = win
            .tabs
            .iter()
            .map(|t| {
                let command = t
                    .running_command()
                    .map(|c| pty::shell_join(&c))
                    .or_else(|| t.launch.as_ref().map(|l| pty::shell_join(&l.command)))
                    .or_else(|| t.group_command.clone())
                    .unwrap_or_default();
                let dir = match (t.cwd(), t.home()) {
                    (Some(d), Some(h)) if d == h => String::new(),
                    (Some(d), Some(h)) => match d.strip_prefix(&h) {
                        Ok(rest) => format!("~/{}", rest.display()),
                        Err(_) => d.display().to_string(),
                    },
                    (Some(d), None) => d.display().to_string(),
                    (None, _) => String::new(),
                };
                let name = t.group_title.clone().or_else(|| t.custom_title.clone()).unwrap_or_default();
                GroupTab { name, command, dir }
            })
            .collect();
        let group = TabGroup { name: trf!("Tab group {}", "Flikgrupp {}", self.config.groups.len() + 1), tabs };
        win.menu = None;
        let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
        win.dialogs.push(Dialog::Groups(GroupDialog::with_new(&self.config.groups, profile, group)));
        win.window.request_redraw();
    }

    /// Submenu "Open Tab Group".
    pub(super) fn group_items(&self) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = self
            .config
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                MenuItem::action(g.name.clone(), Action::OpenGroup(i)).shortcut(Some(lang::tabs(g.tabs.len())))
            })
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(MenuItem::action(tr!("Save Tabs as Group…", "Spara flikarna som grupp…"), Action::SaveTabsAsGroup));
        items.push(MenuItem::action(tr!("Manage Tab Groups…", "Hantera flikgrupper…"), Action::ManageGroups));
        items
    }
}
