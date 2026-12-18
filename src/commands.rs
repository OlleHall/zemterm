use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::vte::ansi::Handler;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Fullscreen, WindowId};

use crate::App;
use crate::actions::{Action, Bindings};
use crate::canvas::Rect;
use crate::config::{self, TabBarPosition};
use crate::dialog::{
    Dialog, DialogResult, FontPicker, GroupDialog, InputDialog, Outcome, PickerPurpose, RemoteDialog, SettingsDialog,
    VoiceDialog,
};
use crate::menu::{Menu, MenuKind};
use crate::session::Session;

impl App {
    pub(super) fn perform(&mut self, el: &ActiveEventLoop, wid: WindowId, action: Action) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        match action {
            Action::None => {},
            Action::NewTab => self.new_tab(wid),
            Action::NewWindow => {
                let cwd = win.active_tab().and_then(Session::cwd);
                self.create_window(el, cwd, None);
            },
            Action::CloseTab => {
                let i = win.active;
                self.close_tab(el, wid, i);
            },
            Action::CloseWindow => self.close_window(el, wid),
            Action::CloseWindowEndTabs => {
                for tab in &mut win.tabs {
                    tab.ending = true;
                }
                self.close_window(el, wid);
            },
            Action::OpenHostWindow(first) => self.open_host_window(el, first),
            Action::NextTab | Action::PrevTab => {
                let n = win.tabs.len();
                if n > 1 {
                    let i = if action == Action::NextTab { (win.active + 1) % n } else { (win.active + n - 1) % n };
                    self.activate_tab(wid, i);
                }
            },
            Action::GotoTab(n) => {
                if n >= 1 && n <= win.tabs.len() {
                    self.activate_tab(wid, n - 1);
                }
            },
            Action::MoveTabLeft => {
                if win.active > 0 {
                    win.tabs.swap(win.active, win.active - 1);
                    win.active -= 1;
                    win.window.request_redraw();
                }
            },
            Action::MoveTabRight => {
                if win.active + 1 < win.tabs.len() {
                    win.tabs.swap(win.active, win.active + 1);
                    win.active += 1;
                    win.window.request_redraw();
                }
            },
            Action::DetachTab => {
                if win.tabs.len() > 1 {
                    let i = win.active;
                    let s = win.tabs.remove(i);
                    win.active = i.min(win.tabs.len() - 1);
                    win.relayout(&self.config, &mut self.fonts);
                    win.window.request_redraw();
                    self.create_window(el, None, Some(s));
                }
            },
            Action::RenameTab => {
                if let Some(t) = win.active_tab() {
                    let cur = t.group_title.clone().or_else(|| t.custom_title.clone()).unwrap_or_default();
                    win.dialogs.push(Dialog::Input(InputDialog::rename_tab(&cur)));
                    win.window.request_redraw();
                }
            },
            Action::Copy => self.copy_selection(wid, false),
            Action::Paste => self.paste(wid, false),
            Action::PasteSelection => self.paste(wid, true),
            Action::SelectAll => {
                if let Some(t) = win.active_tab() {
                    let mut term = t.term.lock();
                    let (top, bottom, last) = (term.topmost_line(), term.bottommost_line(), term.last_column());
                    let mut sel = Selection::new(SelectionType::Lines, Point::new(top, Column(0)), Side::Left);
                    sel.update(Point::new(bottom, last), Side::Right);
                    term.selection = Some(sel);
                }
                win.window.request_redraw();
                self.copy_selection(wid, true);
            },
            Action::FontBigger | Action::FontSmaller => {
                if let Some(t) = win.active_tab() {
                    let step = if action == Action::FontBigger { 1.0 } else { -1.0 };
                    let size = (t.font_size + step).round();
                    self.set_tab_font(wid, None, Some(size));
                }
            },
            Action::FontReset => {
                let size = self.config.font_size;
                self.set_tab_font(wid, None, Some(size));
            },
            Action::SetFontSize(s) => self.set_tab_font(wid, None, Some(s)),
            Action::SetFontFamily(f) => self.set_tab_font(wid, Some(f), None),
            Action::FontSizeDialog => {
                if let Some(t) = win.active_tab() {
                    let d = InputDialog::font_size(t.font_size, self.config.font_size);
                    win.dialogs.push(Dialog::Input(d));
                    win.window.request_redraw();
                }
            },
            Action::FontPicker => {
                if let Some(t) = win.active_tab() {
                    let p = FontPicker::new(PickerPurpose::Tab, &self.fonts, &t.font_family, t.font_size);
                    win.dialogs.push(Dialog::FontPicker(p));
                    win.window.request_redraw();
                }
            },
            Action::SaveFontAsDefault => {
                if let Some(t) = win.active_tab() {
                    let mut cfg = self.config.clone();
                    cfg.font_family = t.font_family.clone();
                    cfg.font_size = t.font_size;
                    self.apply_settings(cfg);
                }
            },
            Action::SetEncoding(name) => {
                let default = self.config.encoding.clone();
                if let Some(t) = win.active_tab_mut() {
                    t.set_encoding(&name);
                    t.encoding_overridden = t.encoding() != default;
                }
            },
            Action::ResetEncoding => {
                let default = self.config.encoding.clone();
                if let Some(t) = win.active_tab_mut() {
                    t.set_encoding(&default);
                    t.encoding_overridden = false;
                }
            },
            Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollTop
            | Action::ScrollBottom => {
                if let Some(t) = win.active_tab() {
                    let scroll = match action {
                        Action::ScrollLineUp => Scroll::Delta(1),
                        Action::ScrollLineDown => Scroll::Delta(-1),
                        Action::ScrollPageUp => Scroll::PageUp,
                        Action::ScrollPageDown => Scroll::PageDown,
                        Action::ScrollTop => Scroll::Top,
                        _ => Scroll::Bottom,
                    };
                    t.term.lock().scroll_display(scroll);
                    win.window.request_redraw();
                }
            },
            Action::ClearScrollback => {
                if let Some(t) = win.active_tab() {
                    t.term.lock().grid_mut().clear_history();
                    win.window.request_redraw();
                }
            },
            Action::ClearAndReset => {
                if let Some(t) = win.active_tab() {
                    {
                        let mut term = t.term.lock();
                        term.grid_mut().clear_history();
                        term.reset_state();
                    }
                    // Ask the shell to redraw its prompt.
                    t.write_bytes(vec![0x0c]);
                    win.window.request_redraw();
                }
            },
            Action::OpenSettings => {
                if !win.dialogs.iter().any(|d| matches!(d, Dialog::Settings(_))) {
                    let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
                    win.dialogs.push(Dialog::Settings(Box::new(SettingsDialog::new(
                        &self.config,
                        &self.fonts,
                        profile,
                    ))));
                    win.window.request_redraw();
                }
            },
            Action::ToggleFullscreen => {
                win.fullscreen = !win.fullscreen;
                win.window.set_fullscreen(win.fullscreen.then_some(Fullscreen::Borderless(None)));
            },
            Action::ShowMenu => {
                let (x, y) = if win.mouse.x > 0.0 || win.mouse.y > 0.0 {
                    (win.mouse.x, win.mouse.y)
                } else {
                    (win.width as f64 / 3.0, win.height as f64 / 3.0)
                };
                self.open_menu(wid, MenuKind::Context, x, y);
            },
            Action::SettingsEncoding(name) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_encoding(&name);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTabBar(mode) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_tab_bar(mode);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTabPos(pos) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_tab_pos(pos);
                    win.window.request_redraw();
                }
            },
            Action::SettingsTheme(theme) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_ui_theme(theme);
                    win.window.request_redraw();
                }
            },
            Action::SettingsLanguage(language) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_language(language);
                    win.window.request_redraw();
                }
            },
            Action::OpenRemote(host, target) => self.open_remote(wid, host, target),
            Action::FetchRemote(host) => self.fetch_remote(host),
            Action::OpenRemoteWindow(host) => self.open_remote_window(host),
            Action::OpenGroup(i) => {
                win.menu = None;
                self.open_group(wid, i);
            },
            Action::SaveTabsAsGroup => self.save_tabs_as_group(wid),
            Action::SaveStartProfile => {
                if self.connect.is_none() {
                    win.menu = None;
                    win.dialogs.push(Dialog::Input(InputDialog::start_profile()));
                    win.window.request_redraw();
                }
            },
            Action::ManageGroups => {
                win.menu = None;
                let profile = self.connect.as_ref().map(|c| c.target.label.as_str());
                win.dialogs.push(Dialog::Groups(GroupDialog::new(&self.config.groups, profile)));
                win.window.request_redraw();
            },
            Action::ToggleVoice => self.toggle_voice(wid),
            Action::VoiceSettings => self.open_voice_settings(wid),
            Action::ManageRemotes => {
                win.menu = None;
                win.dialogs.push(Dialog::Remotes(RemoteDialog::new(&self.config.remotes)));
                win.window.request_redraw();
            },
            Action::SettingsScheme(index) => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                    s.set_scheme(index);
                    win.window.request_redraw();
                }
            },
            Action::ToggleTabBarPosition => {
                let mut cfg = self.config.clone();
                cfg.tab_bar_position = match cfg.tab_bar_position {
                    TabBarPosition::Top => TabBarPosition::Bottom,
                    TabBarPosition::Bottom => TabBarPosition::Top,
                };
                self.apply_settings(cfg);
            },
        }
        if let Some(w) = self.windows.get_mut(&wid) {
            w.update_title();
        }
    }

    pub(super) fn handle_outcome(&mut self, wid: WindowId, out: Outcome) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        match out {
            Outcome::None => return,
            Outcome::Redraw => {},
            Outcome::Close => {
                win.dialogs.pop();
            },
            Outcome::OpenRemotes => {
                win.dialogs.push(Dialog::Remotes(RemoteDialog::new(&self.config.remotes)));
            },
            Outcome::OpenVoice => {
                win.dialogs.push(Dialog::Voice(VoiceDialog::new(&self.config.voice)));
            },
            Outcome::OpenFontPicker => {
                if let Some(Dialog::Settings(s)) = win.dialogs.last() {
                    let p = FontPicker::new(PickerPurpose::Settings, &self.fonts, s.family(), s.size());
                    win.dialogs.push(Dialog::FontPicker(p));
                }
            },
            Outcome::Dropdown(items, anchor) => {
                let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
                win.menu = Some(Menu::dropdown(items, anchor, &mut self.fonts, win.ui, win.scale, bounds));
            },
            Outcome::Done(result) => {
                let closed = win.dialogs.pop();
                match result {
                    DialogResult::FontSize(v) => self.set_tab_font(wid, None, Some(v)),
                    DialogResult::StartProfile(name) => self.save_start_profile(wid, name),
                    DialogResult::RenameTab(name) => {
                        if let Some(t) = win.active_tab_mut() {
                            t.custom_title = (!name.is_empty()).then_some(name);
                            t.group_title = None;
                            t.set_prog_title(None);
                        }
                        win.update_title();
                    },
                    DialogResult::Font { family, size } => self.set_tab_font(wid, Some(family), Some(size)),
                    DialogResult::SettingsFont { family, size } => {
                        if let Some(Dialog::Settings(s)) = win.dialogs.last_mut() {
                            s.set_font(family, size);
                        }
                    },
                    DialogResult::Settings(cfg) => {
                        if let Some(Dialog::Settings(dialog)) = closed {
                            match config::with_edits(&self.config, &dialog.original, &cfg) {
                                Ok(settings) => self.apply_settings(settings),
                                Err(e) => eprintln!("zemterm: {e}"),
                            }
                        }
                    },
                    DialogResult::Remotes(hosts) => {
                        let old = self.config.clone();
                        self.config.remotes = hosts;
                        self.save_config(&old);
                    },
                    DialogResult::Groups(groups) => {
                        let old = self.config.clone();
                        self.config.groups = groups;
                        self.save_config(&old);
                    },
                    DialogResult::Voice(edited) => {
                        let Some(Dialog::Voice(dialog)) = closed else { return };
                        let v = match config::with_edits(&self.config.voice, &dialog.original, &edited) {
                            Ok(v) => v,
                            Err(e) => {
                                eprintln!("zemterm: {e}");
                                self.redraw(wid);
                                return;
                            },
                        };
                        let changed = v != self.config.voice;
                        let old = self.config.clone();
                        self.config.voice = v;
                        self.save_config(&old);
                        let (bindings, errors) = Bindings::new(&self.config.keybindings, &self.config.voice.shortcut);
                        self.bindings = bindings;
                        for e in errors {
                            eprintln!("zemterm: {e}");
                        }
                        // Record with the new settings right away.
                        if changed && self.voice.is_some() {
                            self.stop_voice();
                            self.start_voice();
                            self.update_voice_ui();
                        }
                    },
                }
            },
        }
        self.redraw(wid);
    }
}
