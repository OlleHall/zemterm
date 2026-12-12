use std::time::Duration;

use arboard::{GetExtLinux, LinuxClipboardKind, SetExtLinux};
use winit::window::WindowId;

use crate::lang::trf;
use crate::session::SessionId;
use crate::{App, upload};

impl App {
    pub(super) fn set_clipboard(&mut self, primary: bool, text: String) {
        if text.is_empty() {
            return;
        }
        if let Some(cb) = &mut self.clipboard {
            let res =
                if primary { cb.set().clipboard(LinuxClipboardKind::Primary).text(text) } else { cb.set_text(text) };
            if let Err(err) = res {
                eprintln!("{}", trf!("zemterm: clipboard: {err}", "zemterm: urklipp: {err}"));
            }
        }
    }

    pub(super) fn get_clipboard(&mut self, primary: bool) -> Option<String> {
        let cb = self.clipboard.as_mut()?;
        if primary { cb.get().clipboard(LinuxClipboardKind::Primary).text().ok() } else { cb.get_text().ok() }
    }

    pub(super) fn copy_selection(&mut self, wid: WindowId, primary: bool) {
        let text =
            self.windows.get(&wid).and_then(|w| w.active_tab()).and_then(|t| t.term.lock().selection_to_string());
        if let Some(text) = text {
            self.set_clipboard(primary, text);
        }
    }

    pub(super) fn paste(&mut self, wid: WindowId, primary: bool) {
        let Some(text) = self.get_clipboard(primary) else {
            // No text: a picture is saved as a file and its path pasted.
            if !primary {
                self.paste_image(wid, None);
            }
            return;
        };
        self.voice_last = None;
        if let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) {
            tab.paste(&text);
        }
    }

    /// Save the picture on the clipboard where the shell of the active tab runs and paste
    /// its path; `key` is typed instead when there is no picture.
    pub(super) fn paste_image(&mut self, wid: WindowId, key: Option<String>) {
        let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()) else { return };
        let suffix = if tab.runs_program(upload::IMAGE_PASTERS) { "" } else { " " };
        upload::start(tab.id, upload::Source::Clipboard { key }, tab.agent().cloned(), suffix, self.proxy.clone());
    }

    pub(super) fn on_upload(&mut self, id: SessionId, ev: upload::Event) {
        let Some(win) = self.windows.values_mut().find(|w| w.tabs.iter().any(|t| t.id == id)) else { return };
        let Some(idx) = win.tabs.iter().position(|t| t.id == id) else { return };
        match ev {
            upload::Event::Busy(text) => win.show_osd_for(text, Duration::from_secs(60)),
            upload::Event::Key(key) => win.tabs[idx].write_str(&key),
            upload::Event::Done { result, busy } => {
                if busy.is_some() {
                    win.hide_osd();
                }
                match result {
                    Ok(text) => {
                        win.tabs[idx].paste(&text);
                        self.voice_last = None;
                    },
                    Err(why) => win.show_osd_for(why, Duration::from_secs(6)),
                }
            },
        }
    }
}
