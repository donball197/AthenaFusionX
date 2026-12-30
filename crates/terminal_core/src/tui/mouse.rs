use super::selection::{
    base64_encode, directive_byte_at, directive_cursor_pos, extract_screen_selection,
    word_bounds_at,
};
use super::{App, Focus};
use crossterm::{
    event::{
        DisableMouseCapture, EnableMouseCapture, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    ExecutableCommand,
};
use ratatui::layout::Position;
use std::io::stdout;
use std::time::{Duration, Instant};

impl App {
    pub(super) fn directive_selection(&self) -> Option<(usize, usize)> {
        let anchor = self.input_sel_anchor?;
        let a = anchor.min(self.input_buf.len());
        let b = self.input_cursor.min(self.input_buf.len());
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    pub(super) fn delete_directive_selection(&mut self) -> bool {
        if let Some((lo, hi)) = self.directive_selection() {
            self.input_buf.drain(lo..hi);
            self.input_cursor = lo;
            self.input_sel_anchor = None;
            true
        } else {
            false
        }
    }

    pub(super) fn insert_into_directive(&mut self, text: &str) -> usize {
        self.delete_directive_selection();
        let clean: String = text
            .chars()
            .filter(|&c| c != '\0')
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect();
        if clean.is_empty() {
            return 0;
        }
        let idx = self.input_cursor.min(self.input_buf.len());
        self.input_buf.insert_str(idx, &clean);
        self.input_cursor = idx + clean.len();
        self.input_sel_anchor = None;
        self.keep_directive_cursor_visible();
        clean.chars().count()
    }

    pub(super) fn keep_directive_cursor_visible(&mut self) {
        let w = self.last_input_inner.width;
        let h = self.last_input_inner.height;
        if w == 0 || h == 0 {
            return;
        }
        let cur_row = directive_cursor_pos(&self.input_buf, self.input_cursor, w as usize).0;
        let vis_h = h.max(1) as usize;
        if cur_row < self.input_scroll {
            self.input_scroll = cur_row;
        } else if cur_row >= self.input_scroll + vis_h {
            self.input_scroll = cur_row + 1 - vis_h;
        }
    }

    pub(super) fn directive_byte_from_mouse(&self, col: u16, row: u16) -> usize {
        let inner = self.last_input_inner;
        if inner.width == 0 || inner.height == 0 {
            return self.input_buf.len();
        }
        let clamped_col = col.clamp(inner.x, inner.x + inner.width - 1) - inner.x;
        let clamped_row = row.clamp(inner.y, inner.y + inner.height - 1) - inner.y;
        directive_byte_at(
            &self.input_buf,
            inner.width as usize,
            self.input_scroll,
            clamped_row as usize,
            clamped_col as usize,
        )
    }

    pub(super) fn copy_text_osc52(&mut self, text: &str, label: &str) {
        if text.is_empty() {
            self.status_notice = "Nothing to copy".into();
            return;
        }
        self.clipboard = text.to_string();
        let b64 = base64_encode(text.as_bytes());
        let osc = format!("\x1b]52;c;{}\x07", b64);
        let mut out = stdout();
        let _ = std::io::Write::write_all(&mut out, osc.as_bytes());
        let _ = std::io::Write::flush(&mut out);
        let lines = text.lines().count().max(1);
        let chars = text.chars().count();
        self.status_notice =
            format!("Copied {} char(s) / {} line(s) from {} (OSC 52)", chars, lines, label);
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.input_dragging && self.handle_input_drag_mouse(mouse) {
            return;
        }
        if self.term_dragging && self.handle_term_drag_mouse(mouse) {
            return;
        }

        let pos = Position::new(mouse.column, mouse.row);
        if self.last_term_inner.contains(pos) {
            self.handle_term_pane_mouse(mouse);
            return;
        }
        if self.last_input_rect.contains(pos) {
            self.handle_input_box_mouse(mouse);
            return;
        }
        if self.last_sidebar_rect.contains(pos) {
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => self.focus = Focus::CortexInput,
                MouseEventKind::ScrollUp => {
                    self.cortex_scroll = self.cortex_scroll.saturating_add(3);
                }
                MouseEventKind::ScrollDown => {
                    self.cortex_scroll = self.cortex_scroll.saturating_sub(3);
                }
                _ => {}
            }
            return;
        }
        if self.last_tabs_rect.contains(pos)
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            let rel_x = mouse.column.saturating_sub(self.last_tabs_rect.x) as usize;
            let tab_est = rel_x / 18;
            if tab_est < self.tabs.len() {
                self.active_tab = tab_est;
                self.focus = Focus::Terminal;
            }
        }
    }

    pub(super) fn handle_input_drag_mouse(&mut self, mouse: MouseEvent) -> bool {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                self.input_cursor = self.directive_byte_from_mouse(mouse.column, mouse.row);
                self.keep_directive_cursor_visible();
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.input_cursor = self.directive_byte_from_mouse(mouse.column, mouse.row);
                self.input_dragging = false;
                if let Some((lo, hi)) = self.directive_selection() {
                    let sel = self.input_buf[lo..hi].to_string();
                    self.copy_text_osc52(&sel, "directive");
                } else {
                    self.input_sel_anchor = None;
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_term_drag_mouse(&mut self, mouse: MouseEvent) -> bool {
        let ti = self.last_term_inner;
        if ti.width == 0 || ti.height == 0 {
            self.term_dragging = false;
            return false;
        }
        let c = mouse.column.clamp(ti.x, ti.x + ti.width - 1) - ti.x;
        let r = mouse.row.clamp(ti.y, ti.y + ti.height - 1) - ti.y;
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((start, _)) = self.term_sel {
                    self.term_sel = Some((start, (c, r)));
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.term_dragging = false;
                if let Some((start, _)) = self.term_sel {
                    let end = (c, r);
                    self.term_sel = Some((start, end));
                    if start != end {
                        let txt = self
                            .tabs
                            .get(self.active_tab)
                            .map(|tab| extract_screen_selection(&tab.screen, start, end));
                        if let Some(txt) = txt {
                            self.copy_text_osc52(&txt, "shell");
                        }
                    } else {
                        self.term_sel = None;
                    }
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_term_pane_mouse(&mut self, mouse: MouseEvent) {
        let rel_c = mouse.column - self.last_term_inner.x;
        let rel_r = mouse.row - self.last_term_inner.y;
        let reporting = self.tabs.get(self.active_tab).is_some_and(|t| t.screen.mouse_reporting);
        if reporting {
            let (rel_x, rel_y) = (rel_c + 1, rel_r + 1);
            let seq = match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    Some(format!("\x1b[<0;{};{}M", rel_x, rel_y))
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    Some(format!("\x1b[<0;{};{}m", rel_x, rel_y))
                }
                MouseEventKind::ScrollUp => Some(format!("\x1b[<64;{};{}M", rel_x, rel_y)),
                MouseEventKind::ScrollDown => Some(format!("\x1b[<65;{};{}M", rel_x, rel_y)),
                _ => None,
            };
            if let (Some(s), Some(tab)) = (seq, self.active_tab_mut()) {
                let _ = tab.pty.write_all(s.as_bytes());
                return;
            }
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.focus = Focus::Terminal;
                self.term_sel = Some(((rel_c, rel_r), (rel_c, rel_r)));
                self.term_dragging = true;
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if let Some((a, b)) = self.term_sel {
                    if a != b {
                        let txt = self
                            .tabs
                            .get(self.active_tab)
                            .map(|tab| extract_screen_selection(&tab.screen, a, b));
                        if let Some(txt) = txt {
                            self.copy_text_osc52(&txt, "shell");
                        }
                    }
                }
            }
            MouseEventKind::ScrollUp => {
                self.term_sel = None;
                if let Some(tab) = self.active_tab_mut() {
                    tab.screen.scroll_view_up(3);
                }
            }
            MouseEventKind::ScrollDown => {
                self.term_sel = None;
                if let Some(tab) = self.active_tab_mut() {
                    tab.screen.scroll_view_down(3);
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_input_box_mouse(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.handle_input_left_click(mouse),
            MouseEventKind::Down(MouseButton::Middle) => {
                self.focus = Focus::CortexInput;
                let idx = self.directive_byte_from_mouse(mouse.column, mouse.row);
                self.input_sel_anchor = None;
                self.input_cursor = idx;
                if self.clipboard.is_empty() {
                    self.status_notice =
                        "Use Ctrl+Shift+V or Shift+MiddleClick to paste from host".into();
                } else {
                    let clip = self.clipboard.clone();
                    let n = self.insert_into_directive(&clip);
                    self.status_notice = format!("Pasted {} char(s) into directive", n);
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.focus = Focus::CortexInput;
                if let Some((lo, hi)) = self.directive_selection() {
                    let sel = self.input_buf[lo..hi].to_string();
                    self.copy_text_osc52(&sel, "directive");
                } else if !self.clipboard.is_empty() {
                    let idx = self.directive_byte_from_mouse(mouse.column, mouse.row);
                    self.input_sel_anchor = None;
                    self.input_cursor = idx;
                    let clip = self.clipboard.clone();
                    let n = self.insert_into_directive(&clip);
                    self.status_notice = format!("Pasted {} char(s) into directive", n);
                } else {
                    self.status_notice = "Host paste: use Shift+RightClick or Ctrl+Shift+V".into();
                }
            }
            MouseEventKind::ScrollUp => self.input_scroll = self.input_scroll.saturating_sub(1),
            MouseEventKind::ScrollDown => self.input_scroll = self.input_scroll.saturating_add(1),
            _ => {}
        }
    }

    pub(super) fn handle_input_left_click(&mut self, mouse: MouseEvent) {
        self.focus = Focus::CortexInput;
        self.term_sel = None;
        let idx = self.directive_byte_from_mouse(mouse.column, mouse.row);
        let now = Instant::now();
        let clicks = match self.last_input_click {
            Some((t, lc, lr, n))
                if now.duration_since(t) <= Duration::from_millis(420)
                    && lc.abs_diff(mouse.column) <= 1
                    && lr == mouse.row =>
            {
                if n >= 3 {
                    1
                } else {
                    n + 1
                }
            }
            _ => 1,
        };
        self.last_input_click = Some((now, mouse.column, mouse.row, clicks));
        if clicks == 2 {
            let (lo, hi) = word_bounds_at(&self.input_buf, idx);
            self.input_sel_anchor = Some(lo);
            self.input_cursor = hi;
            self.input_dragging = false;
            if lo < hi {
                let sel = self.input_buf[lo..hi].to_string();
                self.copy_text_osc52(&sel, "directive");
            }
        } else if clicks == 3 {
            self.input_sel_anchor = Some(0);
            self.input_cursor = self.input_buf.len();
            self.input_dragging = false;
            if !self.input_buf.is_empty() {
                let sel = self.input_buf.clone();
                self.copy_text_osc52(&sel, "directive");
            }
        } else if mouse.modifiers.contains(KeyModifiers::SHIFT) {
            if self.input_sel_anchor.is_none() {
                self.input_sel_anchor = Some(self.input_cursor);
            }
            self.input_cursor = idx;
            self.input_dragging = true;
        } else {
            self.input_sel_anchor = Some(idx);
            self.input_cursor = idx;
            self.input_dragging = true;
        }
        self.keep_directive_cursor_visible();
    }

    pub(super) fn toggle_mouse_capture(&mut self) {
        let mut out = stdout();
        if self.mouse_capture {
            let _ = out.execute(DisableMouseCapture);
            self.mouse_capture = false;
            self.input_dragging = false;
            self.term_dragging = false;
            self.status_notice = "Mouse capture OFF (native drag-copy enabled)".into();
        } else {
            let _ = out.execute(EnableMouseCapture);
            self.mouse_capture = true;
            self.status_notice = "Mouse capture ON (directive & shell click/drag)".into();
        }
    }

    pub(super) fn copy_active_pane_osc52(&mut self) {
        match self.focus {
            Focus::Terminal => {
                if let Some((a, b)) = self.term_sel {
                    if a != b {
                        if let Some(tab) = self.tabs.get(self.active_tab) {
                            let sel = extract_screen_selection(&tab.screen, a, b);
                            self.copy_text_osc52(&sel, "shell selection");
                            return;
                        }
                    }
                }
                let mut lines: Vec<String> = self
                    .tabs
                    .get(self.active_tab)
                    .map(|t| {
                        t.screen
                            .visible_rows()
                            .into_iter()
                            .map(|row| {
                                let s: String = row.iter().map(|c| c.ch).collect();
                                s.trim_end().to_string()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                while lines.last().is_some_and(|l| l.is_empty()) {
                    lines.pop();
                }
                let text = lines.join("\n");
                self.copy_text_osc52(&text, "shell");
            }
            Focus::CortexInput => {
                if let Some((lo, hi)) = self.directive_selection() {
                    let sel = self.input_buf[lo..hi].to_string();
                    self.copy_text_osc52(&sel, "directive selection");
                    return;
                }
                if !self.input_buf.is_empty() {
                    let buf = self.input_buf.clone();
                    self.copy_text_osc52(&buf, "directive");
                    return;
                }
                let start = self.cortex_logs.len().saturating_sub(50);
                let text = self
                    .cortex_logs
                    .iter()
                    .skip(start)
                    .map(|(tag, msg)| format!("[{}] {}", tag, msg))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.copy_text_osc52(&text, "cortex log");
            }
        }
    }
}
