use winit::window::{CursorIcon, WindowId};

use crate::actions::{Action, Bindings};
use crate::canvas::Rect;
use crate::config::{TabBarPosition, fmt_size};
use crate::lang::{tr, trf};
use crate::menu::{Menu, MenuItem, MenuKind};
use crate::{App, dialog, remote};

impl App {
    fn save_profile_item(&self) -> MenuItem {
        MenuItem::action(tr!("Save Start Profile…", "Spara startprofil…"), Action::SaveStartProfile)
            .shortcut(self.bindings.shortcut(&Action::SaveStartProfile))
            .enabled(self.connect.is_none())
    }

    pub(super) fn context_menu(&mut self, wid: WindowId) -> Vec<MenuItem> {
        let sc = |b: &Bindings, a: &Action| b.shortcut(a);
        let Some(win) = self.windows.get(&wid) else { return Vec::new() };
        let Some(tab) = win.active_tab() else { return Vec::new() };
        let has_sel = tab.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty());
        let b = &self.bindings;
        let cur_size = tab.font_size;
        let cur_family = tab.font_family.clone();
        let def_family = self.fonts.resolve_family(&self.config.font_family);
        let def_size = self.config.font_size;

        let mut sizes: Vec<MenuItem> =
            [7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0, 40.0, 48.0]
                .iter()
                .map(|&s: &f32| {
                    let label = if (s - def_size).abs() < 0.01 {
                        trf!("{} pt (default)", "{} pt (standard)", fmt_size(s))
                    } else {
                        format!("{} pt", fmt_size(s))
                    };
                    MenuItem::action(label, Action::SetFontSize(s)).checked((s - cur_size).abs() < 0.01)
                })
                .collect();
        if !sizes.iter().any(|i| i.checked) {
            sizes.insert(
                0,
                MenuItem::action(format!("{} pt", fmt_size(cur_size)), Action::SetFontSize(cur_size)).checked(true),
            );
        }

        let mut families = vec![
            MenuItem::action(
                trf!("Default ({def_family})", "Standard ({def_family})"),
                Action::SetFontFamily(def_family.clone()),
            )
            .checked(cur_family == def_family),
            MenuItem::separator(),
        ];
        let mut list: Vec<String> = self.fonts.mono_families().to_vec();
        if !list.contains(&cur_family) {
            list.push(cur_family.clone());
            list.sort();
        }
        families.extend(
            list.into_iter()
                .map(|f| MenuItem::action(f.clone(), Action::SetFontFamily(f.clone())).checked(f == cur_family)),
        );

        let font_menu = vec![
            MenuItem::header(format!("{cur_family}, {} pt", fmt_size(cur_size))),
            MenuItem::separator(),
            MenuItem::action(tr!("Bigger", "Större"), Action::FontBigger).shortcut(sc(b, &Action::FontBigger)),
            MenuItem::action(tr!("Smaller", "Mindre"), Action::FontSmaller).shortcut(sc(b, &Action::FontSmaller)),
            MenuItem::action(tr!("Set Size…", "Ange storlek…"), Action::FontSizeDialog)
                .shortcut(sc(b, &Action::FontSizeDialog)),
            MenuItem::action(
                trf!("Default Size ({} pt)", "Standardstorlek ({} pt)", fmt_size(def_size)),
                Action::FontReset,
            )
            .shortcut(sc(b, &Action::FontReset))
            .enabled((cur_size - def_size).abs() > 0.01),
            MenuItem::submenu(tr!("Size", "Storlek"), sizes),
            MenuItem::separator(),
            MenuItem::submenu(tr!("Font", "Teckensnitt"), families),
            MenuItem::action(tr!("Choose Font…", "Välj teckensnitt…"), Action::FontPicker),
            MenuItem::separator(),
            MenuItem::action(tr!("Save as Default", "Spara som standard"), Action::SaveFontAsDefault)
                .enabled(cur_family != def_family || (cur_size - def_size).abs() > 0.01),
        ];

        let enc = tab.encoding();
        let mut enc_menu = vec![
            MenuItem::action(trf!("Default ({})", "Standard ({})", self.config.encoding), Action::ResetEncoding)
                .enabled(enc != self.config.encoding),
            MenuItem::separator(),
        ];
        enc_menu.extend(dialog::encoding_items(enc, Action::SetEncoding));

        let n_tabs = win.tabs.len();
        vec![
            MenuItem::action(tr!("Copy", "Kopiera"), Action::Copy).shortcut(sc(b, &Action::Copy)).enabled(has_sel),
            MenuItem::action(tr!("Paste", "Klistra in"), Action::Paste).shortcut(sc(b, &Action::Paste)),
            MenuItem::action(tr!("Select All", "Markera allt"), Action::SelectAll).shortcut(sc(b, &Action::SelectAll)),
            MenuItem::separator(),
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab).shortcut(sc(b, &Action::NewTab)),
            MenuItem::submenu(
                tr!("New Remote Tab", "Ny fjärrflik"),
                remote::hosts_menu(&self.config.remotes, &self.remotes),
            ),
            MenuItem::submenu(tr!("Open Tab Group", "Öppna flikgrupp"), self.group_items()),
            self.save_profile_item(),
            MenuItem::action(tr!("New Window", "Nytt fönster"), Action::NewWindow).shortcut(sc(b, &Action::NewWindow)),
            MenuItem::separator(),
            MenuItem::submenu(tr!("Font and Size", "Teckensnitt och storlek"), font_menu),
            MenuItem::submenu(trf!("Character Encoding ({enc})", "Teckenkodning ({enc})"), enc_menu),
            MenuItem::separator(),
            MenuItem::action(tr!("Rename Tab…", "Byt namn på flik…"), Action::RenameTab)
                .shortcut(sc(b, &Action::RenameTab)),
            MenuItem::action(tr!("Move Tab Left", "Flytta flik åt vänster"), Action::MoveTabLeft)
                .shortcut(sc(b, &Action::MoveTabLeft))
                .enabled(win.active > 0),
            MenuItem::action(tr!("Move Tab Right", "Flytta flik åt höger"), Action::MoveTabRight)
                .shortcut(sc(b, &Action::MoveTabRight))
                .enabled(win.active + 1 < n_tabs),
            MenuItem::action(tr!("Move Tab to New Window", "Flytta flik till nytt fönster"), Action::DetachTab)
                .shortcut(sc(b, &Action::DetachTab))
                .enabled(n_tabs > 1),
            MenuItem::separator(),
            MenuItem::action(tr!("Clear Scrollback and Reset", "Rensa historik och återställ"), Action::ClearAndReset)
                .shortcut(sc(b, &Action::ClearAndReset)),
            MenuItem::action(
                if win.fullscreen {
                    tr!("Exit Full Screen", "Avsluta helskärm")
                } else {
                    tr!("Full Screen", "Helskärm")
                },
                Action::ToggleFullscreen,
            )
            .shortcut(sc(b, &Action::ToggleFullscreen)),
            MenuItem::action(tr!("Voice Mode", "Talläge"), Action::ToggleVoice)
                .shortcut(sc(b, &Action::ToggleVoice))
                .checked(self.voice.is_some()),
            MenuItem::action(tr!("Settings…", "Inställningar…"), Action::OpenSettings)
                .shortcut(sc(b, &Action::OpenSettings)),
            MenuItem::separator(),
            MenuItem::action(tr!("Close Tab", "Stäng flik"), Action::CloseTab).shortcut(sc(b, &Action::CloseTab)),
        ]
    }

    pub(super) fn tab_menu(&self, wid: WindowId) -> Vec<MenuItem> {
        let b = &self.bindings;
        let Some(win) = self.windows.get(&wid) else { return Vec::new() };
        let n = win.tabs.len();
        let mut items = vec![
            MenuItem::action(tr!("New Tab", "Ny flik"), Action::NewTab).shortcut(b.shortcut(&Action::NewTab)),
            MenuItem::submenu(
                tr!("New Remote Tab", "Ny fjärrflik"),
                remote::hosts_menu(&self.config.remotes, &self.remotes),
            ),
            MenuItem::submenu(tr!("Open Tab Group", "Öppna flikgrupp"), self.group_items()),
            self.save_profile_item(),
            MenuItem::action(tr!("Rename…", "Byt namn…"), Action::RenameTab).shortcut(b.shortcut(&Action::RenameTab)),
            MenuItem::separator(),
            MenuItem::action(tr!("Move Left", "Flytta åt vänster"), Action::MoveTabLeft)
                .shortcut(b.shortcut(&Action::MoveTabLeft))
                .enabled(win.active > 0),
            MenuItem::action(tr!("Move Right", "Flytta åt höger"), Action::MoveTabRight)
                .shortcut(b.shortcut(&Action::MoveTabRight))
                .enabled(win.active + 1 < n),
            MenuItem::action(tr!("Move to New Window", "Flytta till nytt fönster"), Action::DetachTab)
                .shortcut(b.shortcut(&Action::DetachTab))
                .enabled(n > 1),
            MenuItem::separator(),
            MenuItem::action(
                match self.config.tab_bar_position {
                    TabBarPosition::Top => tr!("Show Tab Bar at the Bottom", "Visa flikraden nederst"),
                    TabBarPosition::Bottom => tr!("Show Tab Bar at the Top", "Visa flikraden överst"),
                },
                Action::ToggleTabBarPosition,
            )
            .shortcut(b.shortcut(&Action::ToggleTabBarPosition)),
            MenuItem::separator(),
            MenuItem::action(tr!("Close Tab", "Stäng flik"), Action::CloseTab).shortcut(b.shortcut(&Action::CloseTab)),
        ];
        // On a --connect host the tabs of a closed window keep running there.
        if self.connect.as_ref().is_some_and(|c| c.plain.is_none()) {
            let label = tr!("Close Window and End Its Tabs", "Stäng fönstret och avsluta flikarna");
            items.push(MenuItem::action(label, Action::CloseWindowEndTabs));
        }
        items
    }

    pub(super) fn open_menu(&mut self, wid: WindowId, kind: MenuKind, x: f64, y: f64) {
        let items = self.menu_items(wid, kind);
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
        win.menu = Some(Menu::new(items, x, y, &mut self.fonts, win.ui, win.scale, bounds).with_kind(kind));
        win.window.set_cursor(CursorIcon::Default);
        win.window.request_redraw();
    }

    /// The menu of the arrow next to the new tab button.
    pub(super) fn open_new_tab_menu(&mut self, wid: WindowId) {
        let items = self.new_tab_menu();
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let bounds = Rect::new(0, 0, win.width as i32, win.height as i32);
        let button = win.remote_rect.union(&win.plus_rect);
        let menu = Menu::at_button(items, button, &mut self.fonts, win.ui, win.scale, bounds);
        win.menu = Some(menu.with_kind(MenuKind::NewTab));
        // The menu takes the pointer, so the buttons would otherwise stay highlighted.
        win.plus_hover = false;
        win.remote_hover = false;
        win.window.set_cursor(CursorIcon::Default);
        win.window.request_redraw();
    }
}
