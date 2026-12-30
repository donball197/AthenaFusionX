use super::selection::{next_char_boundary, prev_char_boundary};
use super::{App, Focus};
use crate::daemon_client::dispatch_directive;
use crate::keys::{encode_key, encode_paste};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

impl App {
    pub(super) fn handle_crossterm_event(&mut self, ev: Event) -> Result<()> {
        match ev {
            Event::Key(key) => self.handle_key(key)?,
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Paste(text) => self.handle_paste(&text),
            Event::Resize(_, _) => {}
            Event::FocusGained | Event::FocusLost => {}
        }
        Ok(())
    }

    pub(super) fn handle_paste(&mut self, text: &str) {
        match self.focus {
            Focus::Terminal => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.screen.reset_scroll_view();
                    let payload = encode_paste(text, tab.screen.bracketed_paste);
                    let _ = tab.pty.write_all(&payload);
                }
            }
            Focus::CortexInput => {
                let n = self.insert_into_directive(text);
                if n > 0 {
                    self.status_notice = format!("Pasted {} char(s) into directive", n);
                }
            }
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        if matches!(key.kind, KeyEventKind::Release) {
            return Ok(());
        }

        if self.show_help {
            if matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::F(1)
                    | KeyCode::Enter
                    | KeyCode::Char('q')
                    | KeyCode::Char('h')
            ) {
                self.show_help = false;
            }
            return Ok(());
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if self.prefix_mode {
            return self.handle_prefix_key(key, ctrl);
        }

        if ctrl && matches!(key.code, KeyCode::Char('g') | KeyCode::Char('G')) {
            self.prefix_mode = true;
            self.status_notice =
                "PREFIX: h Help | b Sidebar | f Focus | t Tab | w Close | [/] Switch | u/d Scroll | m Mouse | c Copy | q Quit".into();
            return Ok(());
        }

        if self.handle_function_shortcut(key, shift)? {
            return Ok(());
        }

        if alt && self.handle_alt_shortcut(key)? {
            return Ok(());
        }

        match self.focus {
            Focus::Terminal => self.handle_terminal_key(key)?,
            Focus::CortexInput => self.handle_cortex_key(key)?,
        }
        Ok(())
    }

    pub(super) fn toggle_sidebar(&mut self) {
        self.show_sidebar = !self.show_sidebar;
        if !self.show_sidebar {
            self.focus = Focus::Terminal;
        }
    }

    pub(super) fn toggle_sidebar_focus(&mut self) {
        if !self.show_sidebar {
            self.show_sidebar = true;
            self.focus = Focus::CortexInput;
        } else {
            self.focus = match self.focus {
                Focus::Terminal => Focus::CortexInput,
                Focus::CortexInput => Focus::Terminal,
            };
        }
    }

    pub(super) fn open_new_tab(&mut self, set_notice: bool) -> Result<()> {
        let rows = self.last_term_inner.height.max(4);
        let cols = self.last_term_inner.width.max(10);
        self.spawn_tab(rows, cols, None)?;
        self.focus = Focus::Terminal;
        if set_notice {
            self.status_notice = format!("Opened tab {}", self.tabs.len());
        }
        Ok(())
    }

    pub(super) fn step_active_tab(&mut self, delta: isize) {
        if self.tabs.is_empty() {
            return;
        }
        let len = self.tabs.len() as isize;
        self.active_tab = (self.active_tab as isize + delta).rem_euclid(len) as usize;
    }

    pub(super) fn handle_prefix_key(&mut self, key: KeyEvent, ctrl: bool) -> Result<()> {
        self.prefix_mode = false;
        match key.code {
            KeyCode::Char('g') if ctrl => {
                if let Some(tab) = self.active_tab_mut() {
                    let _ = tab.pty.write_all(&[0x07]);
                }
                self.status_notice = "Sent literal ^G to PTY".into();
            }
            KeyCode::Char('h') | KeyCode::Char('?') => self.show_help = true,
            KeyCode::Char('b') => self.toggle_sidebar(),
            KeyCode::Char('f') | KeyCode::Tab => self.toggle_sidebar_focus(),
            KeyCode::Char('t') | KeyCode::Char('n') => self.open_new_tab(true)?,
            KeyCode::Char('w') | KeyCode::Char('x') => self.close_active_tab()?,
            KeyCode::Char('p') | KeyCode::Char('[') | KeyCode::Left => self.step_active_tab(-1),
            KeyCode::Char(']') | KeyCode::Right => self.step_active_tab(1),
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                if idx < self.tabs.len() {
                    self.active_tab = idx;
                }
            }
            KeyCode::Char('u') | KeyCode::PageUp => match self.focus {
                Focus::Terminal => {
                    if let Some(tab) = self.active_tab_mut() {
                        let step = (tab.screen.rows() / 2).max(1) as usize;
                        tab.screen.scroll_view_up(step);
                    }
                }
                Focus::CortexInput => {
                    self.cortex_scroll = self.cortex_scroll.saturating_add(5);
                }
            },
            KeyCode::Char('d') | KeyCode::PageDown => match self.focus {
                Focus::Terminal => {
                    if let Some(tab) = self.active_tab_mut() {
                        let step = (tab.screen.rows() / 2).max(1) as usize;
                        tab.screen.scroll_view_down(step);
                    }
                }
                Focus::CortexInput => {
                    self.cortex_scroll = self.cortex_scroll.saturating_sub(5);
                }
            },
            KeyCode::Char('m') => self.toggle_mouse_capture(),
            KeyCode::Char('c') => self.copy_active_pane_osc52(),
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Esc => self.status_notice = "Prefix cancelled".into(),
            _ => self.status_notice = "Unknown Ctrl+G key (Ctrl+G h for help)".into(),
        }
        Ok(())
    }

    pub(super) fn handle_function_shortcut(&mut self, key: KeyEvent, shift: bool) -> Result<bool> {
        match key.code {
            KeyCode::F(1) => self.show_help = true,
            KeyCode::F(2) => self.toggle_sidebar(),
            KeyCode::F(3) => self.toggle_sidebar_focus(),
            KeyCode::F(4) => self.open_new_tab(true)?,
            KeyCode::F(5) => self.step_active_tab(-1),
            KeyCode::F(6) => self.step_active_tab(1),
            KeyCode::F(10) => self.should_quit = true,
            KeyCode::PageUp if shift => {
                if let Some(tab) = self.active_tab_mut() {
                    let step = (tab.screen.rows() / 2).max(1) as usize;
                    tab.screen.scroll_view_up(step);
                }
            }
            KeyCode::PageDown if shift => {
                if let Some(tab) = self.active_tab_mut() {
                    let step = (tab.screen.rows() / 2).max(1) as usize;
                    tab.screen.scroll_view_down(step);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn handle_alt_shortcut(&mut self, key: KeyEvent) -> Result<bool> {
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('b') => self.toggle_sidebar(),
            KeyCode::Char('m') => self.toggle_sidebar_focus(),
            KeyCode::Char('t') => self.open_new_tab(false)?,
            KeyCode::Char('w') => self.close_active_tab()?,
            KeyCode::Left => self.step_active_tab(-1),
            KeyCode::Right => self.step_active_tab(1),
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                if idx < self.tabs.len() {
                    self.active_tab = idx;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn handle_terminal_key(&mut self, key: KeyEvent) -> Result<()> {
        if let Some(tab) = self.tabs.get(self.active_tab) {
            if tab.exited.is_some() && key.code == KeyCode::Enter {
                self.respawn_active_tab()?;
                return Ok(());
            }
        }
        if let Some(tab) = self.active_tab_mut() {
            tab.screen.reset_scroll_view();
            if let Some(bytes) = encode_key(key, tab.screen.app_cursor_keys) {
                let _ = tab.pty.write_all(&bytes);
            }
        }
        Ok(())
    }

    pub(super) fn handle_cortex_key(&mut self, key: KeyEvent) -> Result<()> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.input_sel_anchor = None;
                self.focus = Focus::Terminal;
            }
            KeyCode::Enter => {
                let cmd = self.input_buf.trim().to_string();
                self.input_buf.clear();
                self.input_cursor = 0;
                self.input_scroll = 0;
                self.input_sel_anchor = None;
                self.history_idx = None;
                if !cmd.is_empty() {
                    self.input_history.push(cmd.clone());
                    self.execute_cortex_command(cmd);
                }
            }
            KeyCode::Char('c') if ctrl => {
                let text = if let Some((lo, hi)) = self.directive_selection() {
                    self.input_buf[lo..hi].to_string()
                } else {
                    self.input_buf.clone()
                };
                self.copy_text_osc52(&text, "directive");
            }
            KeyCode::Char('x') if ctrl => {
                let text = if let Some((lo, hi)) = self.directive_selection() {
                    let s = self.input_buf[lo..hi].to_string();
                    self.delete_directive_selection();
                    s
                } else {
                    let s = std::mem::take(&mut self.input_buf);
                    self.input_cursor = 0;
                    self.input_scroll = 0;
                    self.input_sel_anchor = None;
                    s
                };
                self.copy_text_osc52(&text, "directive");
                self.keep_directive_cursor_visible();
            }
            KeyCode::Char('v') if ctrl => {
                if self.clipboard.is_empty() {
                    self.status_notice =
                        "Use Ctrl+Shift+V or Shift+RightClick to paste from host".into();
                } else {
                    let clip = self.clipboard.clone();
                    let n = self.insert_into_directive(&clip);
                    self.status_notice = format!("Pasted {} char(s) from TUI clipboard", n);
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.input_buf.clear();
                self.input_cursor = 0;
                self.input_scroll = 0;
                self.input_sel_anchor = None;
            }
            KeyCode::Char('a') if ctrl => {
                self.input_sel_anchor = None;
                self.input_cursor = 0;
                self.keep_directive_cursor_visible();
            }
            KeyCode::Char('e') if ctrl => {
                self.input_sel_anchor = None;
                self.input_cursor = self.input_buf.len();
                self.keep_directive_cursor_visible();
            }
            KeyCode::Char(c) if !ctrl => {
                self.delete_directive_selection();
                self.input_buf.insert(self.input_cursor, c);
                self.input_cursor += c.len_utf8();
                self.input_sel_anchor = None;
                self.keep_directive_cursor_visible();
            }
            KeyCode::Backspace => {
                if !self.delete_directive_selection() && self.input_cursor > 0 {
                    let prev = prev_char_boundary(&self.input_buf, self.input_cursor);
                    self.input_buf.drain(prev..self.input_cursor);
                    self.input_cursor = prev;
                }
                self.keep_directive_cursor_visible();
            }
            KeyCode::Delete => {
                if !self.delete_directive_selection() && self.input_cursor < self.input_buf.len() {
                    let next = next_char_boundary(&self.input_buf, self.input_cursor);
                    self.input_buf.drain(self.input_cursor..next);
                }
                self.keep_directive_cursor_visible();
            }
            KeyCode::Left => {
                if shift {
                    if self.input_sel_anchor.is_none() {
                        self.input_sel_anchor = Some(self.input_cursor);
                    }
                } else {
                    self.input_sel_anchor = None;
                }
                self.input_cursor = prev_char_boundary(&self.input_buf, self.input_cursor);
                self.keep_directive_cursor_visible();
            }
            KeyCode::Right => {
                if shift {
                    if self.input_sel_anchor.is_none() {
                        self.input_sel_anchor = Some(self.input_cursor);
                    }
                } else {
                    self.input_sel_anchor = None;
                }
                self.input_cursor = next_char_boundary(&self.input_buf, self.input_cursor);
                self.keep_directive_cursor_visible();
            }
            KeyCode::Home => {
                if shift {
                    if self.input_sel_anchor.is_none() {
                        self.input_sel_anchor = Some(self.input_cursor);
                    }
                } else {
                    self.input_sel_anchor = None;
                }
                self.input_cursor = 0;
                self.keep_directive_cursor_visible();
            }
            KeyCode::End => {
                if shift {
                    if self.input_sel_anchor.is_none() {
                        self.input_sel_anchor = Some(self.input_cursor);
                    }
                } else {
                    self.input_sel_anchor = None;
                }
                self.input_cursor = self.input_buf.len();
                self.keep_directive_cursor_visible();
            }
            KeyCode::Up => {
                if !self.input_history.is_empty() {
                    let next_idx = match self.history_idx {
                        None => self.input_history.len() - 1,
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    self.history_idx = Some(next_idx);
                    self.input_buf = self.input_history[next_idx].clone();
                    self.input_cursor = self.input_buf.len();
                    self.input_sel_anchor = None;
                    self.keep_directive_cursor_visible();
                }
            }
            KeyCode::Down => {
                if let Some(i) = self.history_idx {
                    if i + 1 < self.input_history.len() {
                        self.history_idx = Some(i + 1);
                        self.input_buf = self.input_history[i + 1].clone();
                    } else {
                        self.history_idx = None;
                        self.input_buf.clear();
                    }
                    self.input_cursor = self.input_buf.len();
                    self.input_sel_anchor = None;
                    self.keep_directive_cursor_visible();
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn execute_cortex_command(&mut self, cmd: String) {
        if cmd == "/clear" {
            self.cortex_logs.clear();
            self.stream_partial.clear();
            self.status_notice = "Cleared Cortex log".into();
            return;
        }
        if cmd == "/help" {
            self.push_cortex_log(
                "HELP",
                "Commands: /clear | /vitals | /audit | /adopt <repo> [focus] | /shell <cmd> | prompt -> /api/task",
            );
            return;
        }
        if cmd == "/audit" {
            self.push_cortex_log("AUDIT", "Running workspace self-audit...");
            self.status_notice = "Running self-audit...".into();
            crate::daemon_client::dispatch_self_audit(
                self.daemon_cfg.clone(),
                self.daemon_tx.clone(),
            );
            return;
        }
        if cmd == "/adopt" || cmd.starts_with("/adopt ") {
            let rest = cmd.strip_prefix("/adopt").unwrap_or("").trim();
            let mut parts = rest.splitn(2, char::is_whitespace);
            let repo = parts.next().unwrap_or("").trim().to_string();
            let focus = parts.next().unwrap_or("").trim().to_string();
            if repo.is_empty() {
                self.push_cortex_log("HELP", "Usage: /adopt <local_path_or_https_url> [focus]");
                return;
            }
            self.push_cortex_log("ADOPT", &format!("Examining repo '{}'...", repo));
            self.status_notice = format!("Examining {}...", repo);
            crate::daemon_client::dispatch_adopt_examine(
                self.daemon_cfg.clone(),
                repo,
                focus,
                self.daemon_tx.clone(),
            );
            return;
        }
        if cmd == "/vitals" {
            let v = &self.vitals;
            self.push_cortex_log(
                "VITALS",
                &format!(
                    "daemon={} cpu={:.1}% ram={:.2}/{:.2}G temp={:.1}C res={:.3} vmos={} nodes={}",
                    if v.daemon_online { "ONLINE" } else { "OFFLINE" },
                    v.cpu_load,
                    v.ram_gb,
                    v.total_ram_gb,
                    v.temperature,
                    v.resonance,
                    v.active_vmos,
                    v.cluster_nodes
                ),
            );
            return;
        }
        if let Some(shell_cmd) = cmd.strip_prefix("/shell ") {
            if let Some(tab) = self.active_tab_mut() {
                tab.screen.reset_scroll_view();
                let mut bytes = shell_cmd.as_bytes().to_vec();
                bytes.push(b'\r');
                let _ = tab.pty.write_all(&bytes);
                self.status_notice = format!("Sent command to Tab {}", tab.id);
            }
            return;
        }
        self.push_cortex_log("PROMPT", &cmd);
        self.status_notice = "Dispatching directive...".into();
        dispatch_directive(self.daemon_cfg.clone(), cmd, self.daemon_tx.clone());
    }

}
