use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::lang::trf;
use crate::session::{Session, SpawnParams};
use crate::window::{TermWindow, UI_FONT_PT};
use crate::{App, config, make_icon, remote};

impl App {
    pub(super) fn spawn_session(
        &mut self,
        wid: WindowId,
        cwd: Option<PathBuf>,
        command: Option<Vec<String>>,
    ) -> Option<Session> {
        self.spawn_with(wid, cwd, command, None)
    }

    /// A tab for terminal `remote` of the --connect host (`cwd` for a new shell if it is gone).
    pub(super) fn spawn_attached(&mut self, wid: WindowId, remote: u32, cwd: Option<PathBuf>) -> Option<Session> {
        self.spawn_with(wid, cwd, None, Some(remote))
    }

    fn spawn_with(
        &mut self,
        wid: WindowId,
        cwd: Option<PathBuf>,
        command: Option<Vec<String>>,
        attach: Option<u32>,
    ) -> Option<Session> {
        // On a --connect host the agent runs it; without one, plain ssh (where a directory
        // on the host can not be given).
        let (agent, cwd, command, title) = match &self.connect {
            None => (None, cwd, command, None),
            Some(c) if c.plain.is_some() => {
                let ssh = remote::plain_command(&c.target.host, command.as_deref());
                (None, None, Some(ssh), Some(c.target.label.clone()))
            },
            Some(_) => (self.agent_client(), cwd, command, None),
        };
        let attach = attach.filter(|_| agent.is_some());
        let win = self.windows.get(&wid)?;
        let family = self.fonts.resolve_family(&self.config.font_family);
        let set = self.fonts.set(&family, self.config.font_size, win.scale);
        let (size, cell) = win.grid_for(&self.config, &self.fonts, set);
        let id = self.next_id;
        self.next_id += 1;
        let params = SpawnParams {
            id,
            cfg: &self.config,
            cwd,
            size,
            cell,
            font_family: family,
            font_size: self.config.font_size,
            proxy: self.proxy.clone(),
            command,
            agent,
            attach,
        };
        match Session::spawn(params) {
            Ok(mut s) => {
                // Plain ssh: the host's name rather than "dir : ssh" from here.
                s.host_title = title;
                Some(s)
            },
            Err(err) => {
                eprintln!(
                    "{}",
                    trf!("zemterm: could not start a terminal: {err}", "zemterm: kunde inte starta terminal: {err}",)
                );
                None
            },
        }
    }

    pub(super) fn create_window(&mut self, el: &ActiveEventLoop, cwd: Option<PathBuf>, session: Option<Session>) {
        let Some(wid) = self.new_window(el) else { return };
        // Started with --group: the window gets the group's tabs.
        let mut missing_group = None;
        if session.is_none()
            && let Some(name) = self.initial_group.take()
        {
            match self.config.find_group(&name) {
                Some(i) if self.open_group(wid, i) > 0 => return,
                Some(_) => {},
                None => missing_group = Some(name),
            }
        }
        let implicit = self.windows.len() == 1 && session.is_none() && cwd.is_none() && self.initial_command.is_none();
        let session = match session {
            Some(s) => Some(s),
            None => {
                let command = self.initial_command.take();
                self.spawn_session(wid, cwd, command)
            },
        };
        let Some(session) = session else {
            self.windows.remove(&wid);
            if self.windows.is_empty() {
                el.exit();
            }
            return;
        };
        if implicit
            && let Some(crate::connect::Restore::All { placeholder }) =
                self.connect.as_mut().and_then(|c| c.restore.as_mut())
        {
            *placeholder = Some(session.id);
        }
        let win = self.windows.get_mut(&wid).unwrap();
        win.tabs.push(session);
        win.active = 0;
        win.relayout(&self.config, &mut self.fonts);
        win.update_title();
        win.window.request_redraw();
        if let Some(name) = missing_group {
            let missing = trf!("There is no tab group called {name}", "Det finns ingen flikgrupp som heter {name}");
            win.show_osd_for(missing, Duration::from_secs(5));
        }
    }

    /// A new window without tabs yet.
    pub(super) fn new_window(&mut self, el: &ActiveEventLoop) -> Option<WindowId> {
        // Size the window for the configured number of cells at scale 1 (winit applies DPI).
        let family = self.fonts.resolve_family(&self.config.font_family);
        let set = self.fonts.set(&family, self.config.font_size, 1.0);
        let ui_family = self.fonts.ui_family.clone();
        let ui = self.fonts.set(&ui_family, UI_FONT_PT, 1.0);
        let (cw, ch) = (self.fonts.get(set).cell_w, self.fonts.get(set).cell_h);
        let bar = if self.config.tab_bar == config::TabBarMode::Always { self.fonts.get(ui).cell_h + 16 } else { 0 };
        let sb = if self.config.show_scrollbar { 10 } else { 0 };
        let w = self.config.columns as i32 * cw + 6 + sb;
        let h = self.config.lines as i32 * ch + 6 + bar;

        let mut attrs = Window::default_attributes()
            .with_title("zemterm")
            .with_inner_size(LogicalSize::new(w as f64, h as f64))
            .with_min_inner_size(LogicalSize::new(240.0, 140.0))
            .with_window_icon(make_icon())
            .with_theme(Some(self.window_theme()));
        attrs = winit::platform::x11::WindowAttributesExtX11::with_name(attrs, "zemterm", "zemterm");
        attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, "zemterm", "zemterm");
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(err) => {
                eprintln!(
                    "{}",
                    trf!("zemterm: could not create a window: {err}", "zemterm: kunde inte skapa fönster: {err}",)
                );
                if self.windows.is_empty() {
                    el.exit();
                }
                return None;
            },
        };
        let mut tw = match TermWindow::new(window, &mut self.fonts) {
            Ok(tw) => tw,
            Err(err) => {
                eprintln!(
                    "{}",
                    trf!(
                        "zemterm: could not create the drawing surface: {err}",
                        "zemterm: kunde inte skapa ritytan: {err}",
                    )
                );
                if self.windows.is_empty() {
                    el.exit();
                }
                return None;
            },
        };
        let wid = tw.window.id();
        tw.voice = self.voice_phase();
        self.window_seq += 1;
        tw.seq = self.window_seq;
        if let Some(c) = &self.connect {
            tw.host = Some(c.target.label.clone());
            if !c.ready && c.plain.is_none() && c.client.is_some() {
                tw.show_osd_for(
                    trf!("Connecting to {}…", "Ansluter till {}…", c.target.label),
                    Duration::from_secs(60),
                );
            }
        }
        self.windows.insert(wid, tw);
        Some(wid)
    }
}
