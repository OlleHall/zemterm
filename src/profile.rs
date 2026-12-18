//! Local start profiles. Only named tab groups may start commands. Other tabs
//! are counted, so saving a layout never records terminal contents or processes.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::config::Config;
use crate::lang::{tr, trf};
use crate::session::{Session, UserEvent};
use crate::{App, pty, sshkey};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(rename = "window")]
    windows: Vec<SavedWindow>,
}

#[derive(Serialize, Deserialize)]
struct SavedWindow {
    #[serde(flatten)]
    geometry: Geometry,
    tabs: Vec<Tabs>,
    #[serde(default)]
    active: usize,
}

/// Proportions of the available screen, including the window decorations.
#[derive(Default, Serialize, Deserialize)]
struct Geometry {
    #[serde(default)]
    screen: String,
    rect: [f64; 4],
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Tabs {
    Shells(usize),
    Group(String),
}

pub fn path(name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 200 || !name.chars().all(|c| c.is_alphanumeric() || " _-".contains(c)) {
        return Err(
            tr!("Use letters, numbers, spaces, - or _", "Använd bokstäver, siffror, mellanslag, - eller _").into()
        );
    }
    Ok(Config::path().with_file_name("start-profiles").join(format!("{name}.toml")))
}

impl Profile {
    pub fn load(name: &str, config: &Config) -> Result<Self, String> {
        let file = path(name)?;
        let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let profile: Self = toml::from_str(&text).map_err(|e| e.to_string())?;
        profile.validate(config)?;
        Ok(profile)
    }

    /// Check every group before opening the first shell or ssh connection.
    fn validate(&self, config: &Config) -> Result<(), String> {
        let invalid = || tr!("Invalid start profile", "Ogiltig startprofil").to_owned();
        if self.windows.is_empty() || self.windows.len() > 32 {
            return Err(invalid());
        }
        let mut total = 0usize;
        for w in &self.windows {
            let [x, y, width, height] = w.geometry.rect;
            if w.tabs.is_empty()
                || ![x, y].iter().all(|v| (-1.0..1.0).contains(v))
                || ![width, height].iter().all(|&v| v > 0.0 && v <= 2.0)
                || x + width <= 0.0
                || y + height <= 0.0
            {
                return Err(invalid());
            }
            for tabs in &w.tabs {
                let n = match tabs {
                    Tabs::Shells(n) => *n,
                    Tabs::Group(name) => {
                        let i = config
                            .find_group(name)
                            .ok_or_else(|| trf!("Unknown tab group {name}", "Okänd flikgrupp {name}"))?;
                        config.groups[i].tabs.len()
                    },
                };
                if n == 0 || n > 256 - total {
                    return Err(invalid());
                }
                total += n;
            }
        }
        Ok(())
    }

    fn save(&self, name: &str, config: &Config) -> Result<(), String> {
        self.validate(config)?;
        let file = path(name)?;
        let contents = toml::to_string(self).map_err(|e| e.to_string())?;
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        let mut f =
            OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        let result = f.write_all(contents.as_bytes()).and_then(|_| fs::rename(&tmp, &file));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result.map_err(|e| e.to_string())
    }
}

/// A window may have been saved as an SSH group after the connections
/// were opened. Only match the entire window, argument for argument.
fn capture_tabs(sessions: &[Session], config: &Config) -> Vec<Tabs> {
    let origins: Vec<_> = sessions.iter().map(|t| t.group_origin.clone()).collect();
    if origins.iter().all(Option::is_none)
        && let Some(commands) = sessions.iter().map(Session::running_command).collect::<Option<Vec<_>>>()
        && let Some(name) = matching_ssh_group(&commands, config)
    {
        return vec![Tabs::Group(name)];
    }
    tab_plan(&origins, config)
}

fn matching_ssh_group(commands: &[Vec<String>], config: &Config) -> Option<String> {
    let mut groups = config.groups.iter().filter(|g| {
        !g.tabs.is_empty()
            && g.tabs.len() == commands.len()
            && g.tabs
                .iter()
                .zip(commands)
                .all(|(t, args)| sshkey::is_ssh(&t.command) && pty::shell_split(&t.command).as_ref() == Some(args))
    });
    let group = groups.next()?;
    groups.next().is_none().then(|| group.name.clone())
}

/// Keep each complete group in tab order, even when there are extra shell tabs.
fn tab_plan(origins: &[Option<(String, usize)>], config: &Config) -> Vec<Tabs> {
    let mut tabs = Vec::new();
    let mut at = 0;
    while at < origins.len() {
        if let Some((name, 0)) = &origins[at]
            && let Some(i) = config.find_group(name)
            && let n = config.groups[i].tabs.len()
            && n != 0
            && let Some(chunk) = origins.get(at..at + n)
            && chunk.iter().enumerate().all(|(j, origin)| origin.as_ref().is_some_and(|(g, k)| g == name && *k == j))
        {
            tabs.push(Tabs::Group(name.clone()));
            at += n;
        } else {
            if let Some(Tabs::Shells(n)) = tabs.last_mut() {
                *n += 1;
            } else {
                tabs.push(Tabs::Shells(1));
            }
            at += 1;
        }
    }
    tabs
}

impl Geometry {
    fn capture_x11(window: &Window) -> Result<Self, String> {
        let screen = window.current_monitor().ok_or_else(|| tr!("No monitor", "Ingen bildskärm").to_owned())?;
        let p = window.outer_position().map_err(|e| e.to_string())?;
        let s = window.outer_size();
        let base = screen.position();
        let (w, h) = (screen.size().width as f64, screen.size().height as f64);
        Ok(Self {
            screen: screen.name().unwrap_or_default(),
            rect: [(p.x - base.x) as f64 / w, (p.y - base.y) as f64 / h, s.width as f64 / w, s.height as f64 / h],
        })
    }

    fn place_x11(&self, window: &Window) {
        let Some(screen) = window
            .available_monitors()
            .find(|m| m.name().as_ref() == Some(&self.screen))
            .or_else(|| window.current_monitor())
        else {
            return;
        };
        let [x, y, w, h] = self.rect;
        let base = screen.position();
        let (sw, sh) = (screen.size().width as f64, screen.size().height as f64);
        let outer = window.outer_size();
        let inner = window.inner_size();
        let width = ((w * sw).round() as u32).saturating_sub(outer.width.saturating_sub(inner.width));
        let height = ((h * sh).round() as u32).saturating_sub(outer.height.saturating_sub(inner.height));
        let _ = window.request_inner_size(PhysicalSize::new(width.max(1), height.max(1)));
        window.set_outer_position(PhysicalPosition::new(
            base.x + (x * sw).round() as i32,
            base.y + (y * sh).round() as i32,
        ));
    }
}

impl App {
    pub(super) fn open_profile(&mut self, el: &ActiveEventLoop, profile: Profile) {
        let cwd = self.initial_cwd.take();
        let mut ids = Vec::new();
        let mut windows = Vec::new();
        for spec in profile.windows {
            let Some(wid) = self.new_window(el) else { break };
            for tabs in &spec.tabs {
                match tabs {
                    Tabs::Group(name) => {
                        if let Some(i) = self.config.find_group(name) {
                            self.open_group(wid, i);
                        }
                    },
                    Tabs::Shells(n) => {
                        for _ in 0..*n {
                            let Some(s) = self.spawn_session(wid, cwd.clone(), None) else { break };
                            self.windows.get_mut(&wid).unwrap().tabs.push(s);
                        }
                    },
                }
            }
            let win = self.windows.get_mut(&wid).unwrap();
            if win.tabs.is_empty() {
                self.windows.remove(&wid);
                continue;
            }
            win.active = spec.active.min(win.tabs.len() - 1);
            win.relayout(&self.config, &mut self.fonts);
            win.update_title();
            win.window.request_redraw();
            if !self.wayland {
                spec.geometry.place_x11(&win.window);
            }
            ids.push(wid);
            windows.push(spec);
        }
        if ids.is_empty() {
            el.exit();
        } else if self.wayland {
            self.kwin_layout(ids[0], ids, Profile { windows }, None);
        }
    }

    pub(super) fn save_start_profile(&mut self, wid: WindowId, name: String) {
        if self.windows.values().any(|w| w.layout_marker) {
            self.windows
                .get_mut(&wid)
                .unwrap()
                .show_osd(tr!("Layout busy, try again", "Försök igen om en stund").into());
            return;
        }
        let mut ids: Vec<_> = self.windows.keys().copied().collect();
        ids.sort_by_key(|id| self.windows[id].seq);
        let mut windows = Vec::new();
        for id in &ids {
            let win = &self.windows[id];
            let geometry = if self.wayland {
                Geometry::default()
            } else {
                match Geometry::capture_x11(&win.window) {
                    Ok(g) => g,
                    Err(e) => return self.finish_profile(wid, Err(e)),
                }
            };
            windows.push(SavedWindow { geometry, tabs: capture_tabs(&win.tabs, &self.config), active: win.active });
        }
        let profile = Profile { windows };
        if self.wayland {
            self.kwin_layout(wid, ids, profile, Some(name));
        } else {
            self.finish_profile(wid, profile.save(&name, &self.config).map(|_| Some(name)));
        }
    }

    /// Run KWin scripting off the event thread. Wayland has to keep processing
    /// frames while KWin waits for the windows to be mapped and resized.
    fn kwin_layout(&mut self, wid: WindowId, ids: Vec<WindowId>, mut profile: Profile, save: Option<String>) {
        let pid = std::process::id();
        for (i, id) in ids.iter().enumerate() {
            self.windows.get_mut(id).unwrap().mark_layout(Some(&format!("zemterm-layout-{pid}-{i}")));
        }
        let proxy = self.proxy.clone();
        let config = self.config.clone();
        std::thread::spawn(move || {
            let result = kwin(&profile, save.is_none()).and_then(|frames| {
                if let Some(name) = save {
                    profile.windows = profile
                        .windows
                        .into_iter()
                        .zip(frames)
                        .filter_map(|(mut w, frame)| {
                            w.geometry = frame?;
                            Some(w)
                        })
                        .collect();
                    profile.save(&name, &config)?;
                    Ok(Some(name))
                } else {
                    Ok(None)
                }
            });
            let _ = proxy.send_event(UserEvent::ProfileLayout(wid, result));
        });
    }

    pub(super) fn finish_profile(&mut self, wid: WindowId, result: Result<Option<String>, String>) {
        for w in self.windows.values_mut().filter(|w| w.layout_marker) {
            w.mark_layout(None);
        }
        let msg = match result {
            Ok(Some(name)) => trf!("Saved start profile {name}", "Sparade startprofilen {name}"),
            Ok(None) => return,
            Err(e) => {
                eprintln!("zemterm: {e}");
                trf!("Start profile: {e}", "Startprofil: {e}")
            },
        };
        if let Some(w) = self.windows.get_mut(&wid) {
            w.show_osd(msg);
        }
    }
}

fn kwin(profile: &Profile, place: bool) -> Result<Vec<Option<Geometry>>, String> {
    let windows: Vec<_> = profile.windows.iter().map(|w| &w.geometry).collect();
    let request = serde_json::json!({"pid":std::process::id(), "place":place, "windows":windows});
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "-c", include_str!("profile/kwin.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().unwrap();
    let written = writeln!(input, "{request}").and_then(|_| input.write_all(include_bytes!("profile/kwin.js")));
    drop(input);
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() || written.is_err() {
        return Err(tr!(
            "Window positioning needs KWin 6, python3-dbus and python3-gi",
            "Fönsterplacering kräver KWin 6, python3-dbus och python3-gi"
        )
        .into());
    }
    let frames: Vec<Option<Geometry>> = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    if frames.len() != windows.len() {
        return Err(tr!("Missing windows", "Fönster saknas").into());
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{GroupTab, TabGroup};

    fn config() -> Config {
        let tabs = ["ssh alpha", "ssh beta -t sudo -i"]
            .into_iter()
            .map(|cmd| GroupTab { command: cmd.into(), ..Default::default() })
            .collect();
        Config { groups: vec![TabGroup { name: "Servers".into(), tabs }], ..Default::default() }
    }

    #[test]
    fn only_intact_groups_keep_their_commands() {
        let config = config();
        let t = |i| Some(("Servers".to_string(), i));
        assert_eq!(
            tab_plan(&[None, t(0), t(1), None, None], &config),
            [Tabs::Shells(1), Tabs::Group("Servers".into()), Tabs::Shells(2)]
        );
        assert_eq!(tab_plan(&[t(1), t(0), None], &config), [Tabs::Shells(3)]);
        assert_eq!(tab_plan(&[t(0), None, t(1)], &config), [Tabs::Shells(3)]);
    }

    #[test]
    fn manual_ssh_must_match_one_complete_group() {
        let mut config = config();
        let mut args: Vec<_> = config.groups[0].tabs.iter().map(|t| pty::shell_split(&t.command).unwrap()).collect();
        assert_eq!(matching_ssh_group(&args, &config).as_deref(), Some("Servers"));
        assert_eq!(matching_ssh_group(&args[..1], &config), None);
        config.groups.push(config.groups[0].clone());
        assert_eq!(matching_ssh_group(&args, &config), None);
        config.groups.pop();
        args[0][1] = "other".into();
        assert_eq!(matching_ssh_group(&args, &config), None);
        config.groups[0].tabs[0].command = "echo test".into();
        args[0] = vec!["echo".into(), "test".into()];
        assert_eq!(matching_ssh_group(&args, &config), None);
    }

    #[test]
    fn check_profile_before_launching() {
        let config = config();
        let mut p: Profile = toml::from_str(
            r#"
            [[window]]
            rect = [0,0,0.5,0.5]
            tabs = ["Servers", 2]
            [[window]]
            rect = [0.5,0.5,0.5,0.5]
            tabs = [4]
        "#,
        )
        .unwrap();
        p.validate(&config).unwrap();
        assert!(p.validate(&Config::default()).is_err());
        p.windows[1].geometry.rect[0] = f64::NAN;
        assert!(p.validate(&config).is_err());
        p.windows[1].geometry.rect[0] = 0.5;
        for n in [0, 256, usize::MAX] {
            p.windows[1].tabs = vec![Tabs::Shells(n)];
            assert!(p.validate(&config).is_err());
        }
    }

    #[test]
    fn profile_names_stay_in_their_directory() {
        assert!(path("Min skärm 2").unwrap().ends_with("start-profiles/Min skärm 2.toml"));
        for name in ["", " ", "../file", "/tmp/file", "a/b", "--start-profile=test"] {
            assert!(path(name).is_err());
        }
    }
}
