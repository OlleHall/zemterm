use std::cell::RefCell;
use std::time::Instant;

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Direction, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use alacritty_terminal::term::{Term, TermMode};
use winit::event::{ElementState, MouseButton, MouseScrollDelta};
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorIcon, WindowId};

use crate::actions::Action;
use crate::canvas::Rect;
use crate::input::MouseKind;
use crate::menu::{MenuEvent, MenuKind};
use crate::window::{TabDrag, term_mode};
use crate::{App, input};

/// Dragging from a double click extends the whole URL in either direction.
fn double_click_selection(url: Option<SelectionRange>, point: Point, side: Side) -> Selection {
    let Some(url) = url else { return Selection::new(SelectionType::Semantic, point, side) };
    if point < url.start {
        let mut selection = Selection::new(SelectionType::Simple, url.end, Side::Right);
        selection.update(point, side);
        selection
    } else {
        let mut selection = Selection::new(SelectionType::Simple, url.start, Side::Left);
        if point > url.end {
            selection.update(point, side);
        } else {
            selection.update(url.end, Side::Right);
        }
        selection
    }
}

/// Match a URL in terminal cells so soft wraps and wide characters keep their positions.
/// Leave the normal word separators (including colon) alone for everything else.
fn url_at<T>(term: &Term<T>, point: Point) -> Option<SelectionRange> {
    thread_local! {
        static URL: RefCell<RegexSearch> = RefCell::new(
            RegexSearch::new(r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s<>"'`{}|\\]+"#).expect("valid URL pattern")
        );
    }

    let start = term.line_search_left(point);
    let end = term.line_search_right(point);
    let url = URL.with_borrow_mut(|regex| {
        RegexIter::new(start, end, Direction::Right, term, regex)
            .take_while(|m| *m.start() <= point)
            .find(|m| m.contains(&point))
    })?;

    // Keep balanced parentheses in paths and brackets around IPv6 hosts, but
    // leave surrounding punctuation out of the clipboard.
    let start = *url.start();
    let mut end = start;
    let (mut parens, mut brackets) = (0, 0);
    for cell in term.grid().iter_from(start).take_while(|c| c.point <= *url.end()) {
        match cell.c {
            '(' => parens += 1,
            '[' => brackets += 1,
            ')' if parens == 0 => break,
            ']' if brackets == 0 => break,
            ')' => parens -= 1,
            ']' => brackets -= 1,
            '.' | ',' | ':' | ';' | '!' | '?' => continue,
            _ => {},
        }
        end = cell.point;
    }
    (point <= end).then(|| SelectionRange::new(start, end, false))
}

impl App {
    fn report_mouse(&self, wid: WindowId, button: u8, kind: MouseKind, col: usize, row: usize) {
        let Some(win) = self.windows.get(&wid) else { return };
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        if let Some(bytes) = input::mouse_report(mode, button, kind, col, row, win.mods) {
            tab.write_bytes(bytes);
        }
    }

    pub(super) fn on_cursor_moved(&mut self, wid: WindowId, x: f64, y: f64) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        win.mouse.x = x;
        win.mouse.y = y;
        win.window.set_cursor_visible(true);
        if let Some(menu) = win.menu.as_mut() {
            if let MenuEvent::Redraw = menu.mouse_move(&mut self.fonts, x, y) {
                win.window.request_redraw();
            }
            self.run_menu_hook(wid);
            return;
        }
        if !win.dialogs.is_empty() {
            return;
        }
        let lay = win.layout(&self.config, &self.fonts);

        if let Some(drag) = win.mouse.tab_drag.as_mut() {
            if (x - drag.start_x).abs() > 6.0 {
                drag.moved = true;
            }
            if drag.moved && win.tab_rects.len() == win.tabs.len() {
                // Swap with a neighbour once the pointer passes its middle; with tabs of
                // different widths this does not swap back and forth.
                let from = drag.index;
                let mid = |r: Rect| r.x as f64 + r.w as f64 / 2.0;
                let target = if win.tab_rects.get(from + 1).is_some_and(|&r| x > mid(r)) {
                    from + 1
                } else if from > 0 && x < mid(win.tab_rects[from - 1]) {
                    from - 1
                } else {
                    from
                };
                if target != from {
                    let t = win.tabs.remove(from);
                    win.tabs.insert(target, t);
                    drag.index = target;
                    win.active = target;
                    win.window.request_redraw();
                }
            }
            return;
        }

        if let Some(grab) = win.mouse.sb_drag {
            let off = win.offset_for_thumb(lay.scrollbar, y - grab);
            if let Some(t) = win.active_tab() {
                let mut term = t.term.lock();
                let cur = term.grid().display_offset() as i32;
                term.scroll_display(Scroll::Delta(off as i32 - cur));
            }
            win.window.request_redraw();
            return;
        }

        // Hover state in the tab bar.
        let hover = win.tab_index_at(x, y);
        let close_hover = win.close_rects.iter().position(|r| r.contains(x, y));
        let plus_hover = win.plus_rect.contains(x, y);
        let remote_hover = win.remote_rect.contains(x, y);
        let voice_hover = win.voice_rect.contains(x, y);
        if hover != win.tab_hover
            || close_hover != win.close_hover
            || plus_hover != win.plus_hover
            || remote_hover != win.remote_hover
            || voice_hover != win.voice_hover
        {
            win.tab_hover = hover;
            win.close_hover = close_hover;
            win.plus_hover = plus_hover;
            win.remote_hover = remote_hover;
            win.voice_hover = voice_hover;
            win.window.request_redraw();
        }

        let in_term = lay.term.contains(x, y) || (win.mouse.selecting && !lay.tab_bar.contains(x, y));
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE) && !win.mods.shift_key();
        win.window.set_cursor(if in_term && !mouse_mode { CursorIcon::Text } else { CursorIcon::Default });

        if win.mouse.left_down && win.mouse.selecting {
            // Auto-scroll when dragging above or below the terminal.
            if y < lay.term.y as f64 {
                tab.term.lock().scroll_display(Scroll::Delta(1));
            } else if y > lay.term.bottom() as f64 {
                tab.term.lock().scroll_display(Scroll::Delta(-1));
            }
            if let Some((col, row, side)) = win.cell_at(&self.config, &mut self.fonts, x, y) {
                let point = win.grid_point(col, row);
                let tab = win.active_tab().unwrap();
                if let Some(sel) = tab.term.lock().selection.as_mut() {
                    if win.mouse.url_anchor.is_some() {
                        *sel = double_click_selection(win.mouse.url_anchor, point, side);
                    } else {
                        sel.update(point, side);
                    }
                }
                win.window.request_redraw();
            }
            return;
        }

        if mouse_mode && lay.term.contains(x, y) {
            let motion = mode.contains(TermMode::MOUSE_MOTION)
                || (mode.contains(TermMode::MOUSE_DRAG) && win.mouse.report_button.is_some());
            if motion
                && let Some((col, row, _)) = win.cell_at(&self.config, &mut self.fonts, x, y)
                && win.mouse.last_report_cell != Some((col, row))
            {
                win.mouse.last_report_cell = Some((col, row));
                let button = win.mouse.report_button.unwrap_or(3);
                self.report_mouse(wid, button, MouseKind::Motion, col, row);
            }
        }
    }

    pub(super) fn on_mouse_button(
        &mut self,
        el: &ActiveEventLoop,
        wid: WindowId,
        state: ElementState,
        button: MouseButton,
    ) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let (x, y) = (win.mouse.x, win.mouse.y);
        let pressed = state == ElementState::Pressed;

        if let Some(menu) = win.menu.as_mut() {
            if pressed {
                match menu.press(&mut self.fonts, x, y) {
                    MenuEvent::Close => {
                        win.menu = None;
                        win.window.request_redraw();
                    },
                    MenuEvent::Redraw => win.window.request_redraw(),
                    _ => {},
                }
                self.run_menu_hook(wid);
            } else if let MenuEvent::Activate(a) = menu.release(x, y) {
                win.menu = None;
                win.window.request_redraw();
                self.perform(el, wid, a);
            }
            return;
        }
        if let Some(d) = win.dialogs.last_mut() {
            if pressed && button == MouseButton::Left {
                let out = d.press(x, y);
                self.handle_outcome(wid, out);
            }
            return;
        }

        let lay = win.layout(&self.config, &self.fonts);

        // Click counting for double/triple clicks.
        if pressed && button == MouseButton::Left {
            let pos = (x as i32, y as i32);
            let near = (pos.0 - win.mouse.last_click_pos.0).abs() < 5 && (pos.1 - win.mouse.last_click_pos.1).abs() < 5;
            let quick = win.mouse.last_click.is_some_and(|t| t.elapsed().as_millis() < 400);
            win.mouse.click_count = if near && quick { win.mouse.click_count % 3 + 1 } else { 1 };
            win.mouse.last_click = Some(Instant::now());
            win.mouse.last_click_pos = pos;
        }
        let clicks = win.mouse.click_count;

        if !pressed && button == MouseButton::Left {
            win.mouse.left_down = false;
            win.mouse.url_anchor = None;
            win.mouse.tab_drag = None;
            if win.mouse.sb_drag.take().is_some() {
                win.window.request_redraw();
            }
        }

        // Tab bar.
        if pressed && lay.tab_bar.contains(x, y) {
            let tab = win.tab_index_at(x, y);
            let close = win.close_rects.iter().position(|r| r.contains(x, y));
            match button {
                MouseButton::Left => {
                    if win.voice_rect.contains(x, y) {
                        self.toggle_voice(wid);
                    } else if win.plus_rect.contains(x, y) {
                        self.new_tab(wid);
                    } else if win.remote_rect.contains(x, y) {
                        self.open_new_tab_menu(wid);
                    } else if let (Some(i), Some(c)) = (tab, close) {
                        if i == c {
                            self.close_tab(el, wid, i);
                        }
                    } else if let Some(i) = tab {
                        if clicks == 2 {
                            self.activate_tab(wid, i);
                            self.perform(el, wid, Action::RenameTab);
                        } else {
                            self.activate_tab(wid, i);
                            if let Some(w) = self.windows.get_mut(&wid) {
                                w.mouse.tab_drag = Some(TabDrag { index: i, start_x: x, moved: false });
                                w.mouse.left_down = true;
                            }
                        }
                    } else if clicks == 2 {
                        self.new_tab(wid);
                    }
                },
                MouseButton::Middle => {
                    if let Some(i) = tab {
                        self.close_tab(el, wid, i);
                    }
                },
                MouseButton::Right if win.voice_rect.contains(x, y) => self.open_voice_settings(wid),
                MouseButton::Right => {
                    let on_new_tab = win.plus_rect.contains(x, y) || win.remote_rect.contains(x, y);
                    if let Some(i) = tab {
                        self.activate_tab(wid, i);
                    }
                    if on_new_tab {
                        self.open_new_tab_menu(wid);
                    } else {
                        self.open_menu(wid, MenuKind::TabBar, x, y);
                    }
                },
                _ => {},
            }
            return;
        }

        // Scrollbar.
        if pressed && button == MouseButton::Left && lay.scrollbar.contains(x, y) {
            match win.thumb_rect(lay.scrollbar) {
                Some(th) if th.contains(x, y) => {
                    win.mouse.sb_drag = Some(y - th.y as f64);
                },
                Some(th) => {
                    if let Some(t) = win.active_tab() {
                        t.term.lock().scroll_display(if y < th.y as f64 { Scroll::PageUp } else { Scroll::PageDown });
                    }
                },
                None => {},
            }
            win.window.request_redraw();
            return;
        }

        // Terminal area.
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE) && !win.mods.shift_key();
        let cell = win.cell_at(&self.config, &mut self.fonts, x, y);
        let code = match button {
            MouseButton::Left => Some(0u8),
            MouseButton::Middle => Some(1),
            MouseButton::Right => Some(2),
            _ => None,
        };
        if mouse_mode && (lay.term.contains(x, y) || !pressed) {
            if let (Some((col, row, _)), Some(code)) = (cell, code) {
                if pressed {
                    win.mouse.report_button = Some(code);
                    self.report_mouse(wid, code, MouseKind::Press, col, row);
                } else if mode.intersects(TermMode::MOUSE_REPORT_CLICK | TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                {
                    if let Some(w) = self.windows.get_mut(&wid) {
                        w.mouse.report_button = None;
                    }
                    self.report_mouse(wid, code, MouseKind::Release, col, row);
                }
            }
            return;
        }
        if !lay.term.contains(x, y) && pressed {
            return;
        }

        match (button, pressed) {
            (MouseButton::Left, true) => {
                let Some((col, row, side)) = cell else { return };
                let point = win.grid_point(col, row);
                win.mouse.url_anchor = {
                    let mut term = tab.term.lock();
                    let url = if clicks == 2 { url_at(&term, point) } else { None };
                    if clicks == 1
                        && win.mods.shift_key()
                        && let Some(sel) = term.selection.as_mut()
                    {
                        sel.update(point, side);
                    } else {
                        term.selection = Some(match clicks {
                            2 => double_click_selection(url, point, side),
                            3 => Selection::new(SelectionType::Lines, point, side),
                            _ if win.mods.control_key() => Selection::new(SelectionType::Block, point, side),
                            _ => Selection::new(SelectionType::Simple, point, side),
                        });
                    }
                    url
                };
                win.mouse.left_down = true;
                win.mouse.selecting = true;
                win.window.request_redraw();
                if clicks > 1 {
                    self.copy_selection(wid, true);
                }
            },
            (MouseButton::Left, false) => {
                if win.mouse.selecting {
                    let empty = {
                        let mut term = tab.term.lock();
                        let empty = term.selection.as_ref().is_none_or(|s| s.is_empty());
                        if empty {
                            term.selection = None;
                        }
                        empty
                    };
                    win.mouse.selecting = false;
                    if !empty {
                        self.copy_selection(wid, true);
                    }
                    self.redraw(wid);
                }
            },
            (MouseButton::Middle, true) => self.paste(wid, true),
            (MouseButton::Right, true) => {
                self.open_menu(wid, MenuKind::Context, x, y);
            },
            _ => {},
        }
    }

    pub(super) fn on_wheel(&mut self, el: &ActiveEventLoop, wid: WindowId, delta: MouseScrollDelta) {
        let Some(win) = self.windows.get_mut(&wid) else { return };
        let (x, y) = (win.mouse.x, win.mouse.y);
        let cell_h = win
            .active_tab()
            .map(|t| {
                let set = self.fonts.set(&t.font_family, t.font_size, win.scale);
                self.fonts.get(set).cell_h
            })
            .unwrap_or(16) as f64;
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy.round() as i32,
            MouseScrollDelta::PixelDelta(p) => {
                win.mouse.scroll_px += p.y;
                let n = (win.mouse.scroll_px / cell_h).trunc();
                win.mouse.scroll_px -= n * cell_h;
                n as i32
            },
        };
        if lines == 0 {
            return;
        }
        if let Some(menu) = win.menu.as_mut() {
            if let MenuEvent::Redraw = menu.wheel(x, y, lines) {
                win.window.request_redraw();
            }
            return;
        }
        if let Some(d) = win.dialogs.last_mut() {
            let out = d.wheel(lines * 3);
            self.handle_outcome(wid, out);
            return;
        }
        let lay = win.layout(&self.config, &self.fonts);
        if lay.tab_bar.contains(x, y) {
            self.perform(el, wid, if lines > 0 { Action::PrevTab } else { Action::NextTab });
            return;
        }
        if win.mods.control_key() {
            self.perform(el, wid, if lines > 0 { Action::FontBigger } else { Action::FontSmaller });
            return;
        }
        let Some(tab) = win.active_tab() else { return };
        let mode = term_mode(tab);
        let shift = win.mods.shift_key();
        if mode.intersects(TermMode::MOUSE_MODE) && !shift {
            if let Some((col, row, _)) = win.cell_at(&self.config, &mut self.fonts, x, y) {
                let button = if lines > 0 { 64 } else { 65 };
                for _ in 0..lines.abs() {
                    self.report_mouse(wid, button, MouseKind::Press, col, row);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !shift {
            let seq = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            tab.write_str(&seq.repeat(lines.unsigned_abs() as usize * 3));
        } else {
            tab.term.lock().scroll_display(Scroll::Delta(lines * 3));
            win.window.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::GridSize;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn terminal(text: &str, cols: usize) -> Term<VoidListener> {
        let mut term = Term::new(Default::default(), &GridSize { cols, rows: 4 }, VoidListener);
        Processor::<StdSyncHandler>::new().advance(&mut term, text.as_bytes());
        term
    }

    fn selected(term: &mut Term<VoidListener>, line: i32, col: usize) -> String {
        let point = Point::new(Line(line), Column(col));
        term.selection = Some(double_click_selection(url_at(term, point), point, Side::Left));
        term.selection_to_string().unwrap()
    }

    #[test]
    fn double_click_anywhere_in_url() {
        let url = "https://www.zemware.se";
        let mut term = terminal(url, 80);
        for col in 0..url.len() {
            assert_eq!(selected(&mut term, 0, col), url, "column {col}");
        }
    }

    #[test]
    fn selects_only_the_clicked_url_and_keeps_port_query_and_fragment() {
        let url = "http://[::1]:8080/a(b)?q=å&lang=sv#test";
        let mut term = terminal(&format!("https://first.se, ({url})."), 90);
        assert_eq!(selected(&mut term, 0, 5), "https://first.se");
        assert_eq!(selected(&mut term, 0, 41), url);
    }

    #[test]
    fn follows_wrapped_urls_through_scrollback_but_not_newlines() {
        let url = "https://www.zemware.se";
        let mut term = terminal(&format!("{url}\r\nnext\r\nlast"), 10);
        assert_eq!(selected(&mut term, -1, 0), url);
        assert_eq!(selected(&mut term, 1, 1), url);
        assert_eq!(selected(&mut term, 2, 1), "next");
    }

    #[test]
    fn dragging_from_link_keeps_the_whole_address() {
        let mut term = terminal("ab https://www.zemware.se cd", 50);
        let point = |col| Point::new(Line(0), Column(col));
        let url = url_at(&term, point(10));
        for (col, side, expected) in [
            (0, Side::Left, "ab https://www.zemware.se"),
            (27, Side::Right, "https://www.zemware.se cd"),
            (11, Side::Left, "https://www.zemware.se"),
        ] {
            term.selection = Some(double_click_selection(url, point(col), side));
            assert_eq!(term.selection_to_string().unwrap(), expected);
        }
    }

    #[test]
    fn normal_words_still_stop_at_a_colon() {
        let mut term = terminal("namn:värde https://example.com", 60);
        assert_eq!(selected(&mut term, 0, 1), "namn");
        assert_eq!(selected(&mut term, 0, 7), "värde");
    }
}
