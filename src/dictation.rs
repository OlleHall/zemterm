use std::time::Duration;

use alacritty_terminal::term::TermMode;
use winit::window::WindowId;

use crate::dialog::{Dialog, VoiceDialog};
use crate::lang::{tr, trf};
use crate::session::SessionId;
use crate::window::term_mode;
use crate::{App, voice};

impl App {
    pub(super) fn voice_phase(&self) -> voice::Phase {
        match (&self.voice, self.voice_busy, self.voice_hearing) {
            (None, ..) => voice::Phase::Off,
            (Some(_), 1.., _) => voice::Phase::Working,
            (Some(_), 0, true) => voice::Phase::Hearing,
            (Some(_), 0, false) => voice::Phase::Listening,
        }
    }

    /// Show the voice mode state in every window.
    pub(super) fn update_voice_ui(&mut self) {
        let phase = self.voice_phase();
        for win in self.windows.values_mut() {
            if win.voice != phase {
                // The tab bar may appear or disappear with voice mode.
                let resize = (win.voice == voice::Phase::Off) != (phase == voice::Phase::Off);
                win.voice = phase;
                if resize {
                    win.relayout(&self.config, &mut self.fonts);
                }
                win.window.request_redraw();
            }
        }
    }

    /// The window whose active tab gets dictated text.
    fn voice_window(&self) -> Option<WindowId> {
        self.focused_window.filter(|w| self.windows.contains_key(w)).or_else(|| self.windows.keys().next().copied())
    }

    /// A notice in the window that gets dictated text. Errors stay longer, to be read.
    fn voice_notice(&mut self, text: String, error: bool) {
        if let Some(win) = self.voice_window().and_then(|w| self.windows.get_mut(&w)) {
            if error {
                win.show_osd_for(text, Duration::from_secs(5));
            } else {
                win.show_osd(text);
            }
        }
    }

    pub(super) fn start_voice(&mut self) {
        self.voice_gen += 1;
        self.voice = Some(voice::Voice::start(&self.config.voice, self.voice_gen, self.proxy.clone()));
        self.voice_hearing = false;
        self.voice_busy = 0;
        self.voice_last = None;
    }

    pub(super) fn stop_voice(&mut self) {
        self.voice = None;
        self.voice_hearing = false;
        self.voice_busy = 0;
        self.voice_last = None;
    }

    pub(super) fn toggle_voice(&mut self, wid: WindowId) {
        if self.voice.is_some() {
            self.stop_voice();
            self.voice_notice(tr!("Voice mode off", "Talläge av").into(), false);
        } else if self.config.voice.whisper_url.trim().is_empty() {
            self.open_voice_settings(wid);
            return;
        } else {
            self.focused_window = Some(wid);
            self.start_voice();
            self.voice_notice(tr!("Voice mode on", "Talläge på").into(), false);
        }
        self.update_voice_ui();
    }

    pub(super) fn open_voice_settings(&mut self, wid: WindowId) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        win.menu = None;
        win.dialogs.push(Dialog::Voice(VoiceDialog::new(&self.config.voice)));
        win.window.request_redraw();
    }

    pub(super) fn on_voice_event(&mut self, generation: u64, ev: voice::Event) {
        if generation != self.voice_gen || self.voice.is_none() {
            return;
        }
        match ev {
            voice::Event::Hearing(h) => self.voice_hearing = h,
            voice::Event::Utterance(samples) => {
                if let Some(wid) = self.focused_window
                    && let Some(tab) = self.windows.get(&wid).and_then(|w| w.active_tab()).filter(|t| !t.held)
                {
                    if self.voice.as_ref().unwrap().submit(tab.id, samples) {
                        self.voice_busy += 1;
                    } else {
                        self.voice_notice(
                            tr!(
                                "Transcription queue full, skipped utterance",
                                "Kön för tal är full, hoppade över yttrandet"
                            )
                            .into(),
                            true,
                        );
                    }
                }
            },
            voice::Event::Finished => self.voice_busy = self.voice_busy.saturating_sub(1),
            voice::Event::Text(id, text) => self.paste_voice(id, &text),
            voice::Event::Error(e) => self.voice_notice(e, true),
            voice::Event::Failed(e) => {
                self.stop_voice();
                self.voice_notice(trf!("Voice mode was turned off\n{e}", "Talläget stängdes av\n{e}"), true);
            },
        }
        self.update_voice_ui();
    }

    /// Follow the original session even if it moved. Discard results for closed tabs.
    fn paste_voice(&mut self, id: SessionId, text: &str) {
        let Some((wid, index)) = self.find_session(id) else { return };
        let tab = &self.windows[&wid].tabs[index];
        if tab.held {
            return;
        }
        // Without bracketed paste a newline would run the command, so the text stays on one line.
        let bracketed = term_mode(tab).contains(TermMode::BRACKETED_PASTE);
        let mut clean: String = text
            .chars()
            .map(|c| if c == '\t' || (c == '\n' && !bracketed) { ' ' } else { c })
            .filter(|&c| c == '\n' || !c.is_control())
            .collect();
        clean = clean.trim().to_string();
        if clean.is_empty() {
            return;
        }
        if self.voice_last == Some(tab.id) {
            clean.insert(0, ' ');
        }
        tab.paste_with_enter(&clean, self.config.voice.auto_enter);
        if self.config.voice.auto_enter {
            self.voice_last = None;
        } else {
            self.voice_last = Some(tab.id);
        }
    }
}
