use crate::daemon_client::{
    dispatch_directive, spawn_daemon_bridge, DaemonConfig, DaemonEvent, VitalsSnapshot,
};
use crate::keys::{encode_key, encode_paste};
use crate::parser::TerminalParser;
use crate::pty::{PtyEvent, PtySession};
use crate::screen::{CellStyle, ScreenBuffer};
use anyhow::Result;
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    ExecutableCommand,
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Gauge, Paragraph, Tabs, Wrap},
    Frame, Terminal,
};
use std::collections::VecDeque;
use std::io::{self, stdout};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

const BG_DARK: Color = Color::Rgb(10, 14, 18);
const BORDER_DIM: Color = Color::Rgb(42, 60, 74);
const BORDER_ACTIVE: Color = Color::Rgb(0, 221, 255);
const CYAN: Color = Color::Rgb(0, 221, 255);
const GREEN: Color = Color::Rgb(0, 255, 136);
const AMBER: Color = Color::Rgb(255, 184, 56);
const RED: Color = Color::Rgb(255, 76, 106);
const MUTED: Color = Color::Rgb(126, 144, 160);
const TEXT: Color = Color::Rgb(220, 232, 240);

#[derive(Debug, Clone, Default)]
pub struct TuiConfig {
    pub cwd: Option<PathBuf>,
    pub api_url: Option<String>,
    pub shell: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Terminal,
    CortexInput,
}

struct TerminalTab {
    id: usize,
    pty: PtySession,
    screen: ScreenBuffer,
    parser: TerminalParser,
    exited: Option<i32>,
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut out = stdout();
        out.execute(EnterAlternateScreen)?;
        out.execute(EnableBracketedPaste)?;
        Ok(Self { active: true })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            let mut out = stdout();
            let _ = out.execute(DisableBracketedPaste);
            let _ = out.execute(DisableMouseCapture);
            let _ = disable_raw_mode();
            let _ = out.execute(LeaveAlternateScreen);
            let _ = out.execute(Show);
            self.active = false;
        }
    }
}

struct App {
    cfg: TuiConfig,
    daemon_cfg: DaemonConfig,
    tabs: Vec<TerminalTab>,
    active_tab: usize,
    next_tab_id: usize,
    focus: Focus,
    show_sidebar: bool,
    show_help: bool,
    mouse_capture: bool,
    prefix_mode: bool,
    should_quit: bool,
    vitals: VitalsSnapshot,
    cortex_logs: VecDeque<(String, String)>,
    stream_partial: String,
    cortex_scroll: usize,
    input_buf: String,
    input_cursor: usize,
    input_history: Vec<String>,
    history_idx: Option<usize>,
    status_notice: String,
    pty_tx: UnboundedSender<PtyEvent>,
    daemon_tx: UnboundedSender<DaemonEvent>,
    last_term_inner: Rect,
    last_sidebar_rect: Rect,
    last_input_rect: Rect,
    last_tabs_rect: Rect,
}

impl App {
    fn new(
        cfg: TuiConfig,
        daemon_cfg: DaemonConfig,
        pty_tx: UnboundedSender<PtyEvent>,
        daemon_tx: UnboundedSender<DaemonEvent>,
        initial_rows: u16,
        initial_cols: u16,
    ) -> Result<Self> {
        let mut app = Self {
            cfg,
            daemon_cfg,
            tabs: Vec::new(),
            active_tab: 0,
            next_tab_id: 1,
            focus: Focus::Terminal,
            show_sidebar: true,
            show_help: false,
            mouse_capture: false,
            prefix_mode: false,
            should_quit: false,
            vitals: VitalsSnapshot::default(),
            cortex_logs: VecDeque::with_capacity(500),
            stream_partial: String::new(),
            cortex_scroll: 0,
            input_buf: String::new(),
            input_cursor: 0,
            input_history: Vec::new(),
            history_idx: None,
            status_notice: "Ready | Ctrl+G h Help | Mouse OFF (drag-copy OK)".into(),
            pty_tx,
            daemon_tx,
            last_term_inner: Rect::new(1, 4, initial_cols.max(20), initial_rows.max(8)),
            last_sidebar_rect: Rect::default(),
            last_input_rect: Rect::default(),
            last_tabs_rect: Rect::default(),
        };
        app.push_cortex_log(
            "SYS",
            "AthenaFusionX TUI online. Ctrl+G h for shortcuts; mouse capture starts OFF for native copy/paste.",
        );
        app.spawn_tab(initial_rows, initial_cols, None)?;
        Ok(app)
    }

    fn spawn_tab(&mut self, rows: u16, cols: u16, cwd_override: Option<PathBuf>) -> Result<()> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let cwd = cwd_override
            .or_else(|| {
                self.tabs
                    .get(self.active_tab)
                    .and_then(|t| t.pty.current_cwd())
            })
            .or_else(|| self.cfg.cwd.clone());
        let pty = PtySession::spawn(
            id,
            rows.max(4),
            cols.max(10),
            self.cfg.shell.as_deref(),
            &[],
            cwd.as_deref(),
            self.pty_tx.clone(),
        )?;
        let screen = ScreenBuffer::new(rows.max(4), cols.max(10));
        self.tabs.push(TerminalTab {
            id,
            pty,
            screen,
            parser: TerminalParser::new(),
            exited: None,
        });
        self.active_tab = self.tabs.len() - 1;
        Ok(())
    }

    fn respawn_active_tab(&mut self) -> Result<()> {
        let rows = self.last_term_inner.height.max(4);
        let cols = self.last_term_inner.width.max(10);
        let cwd = self.cfg.cwd.clone();
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let pty = PtySession::spawn(
            id,
            rows,
            cols,
            self.cfg.shell.as_deref(),
            &[],
            cwd.as_deref(),
            self.pty_tx.clone(),
        )?;
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.id = id;
            tab.pty = pty;
            tab.screen = ScreenBuffer::new(rows, cols);
            tab.parser = TerminalParser::new();
            tab.exited = None;
        }
        Ok(())
    }

    fn close_active_tab(&mut self) -> Result<()> {
        if self.tabs.len() <= 1 {
            let rows = self.last_term_inner.height.max(4);
            let cols = self.last_term_inner.width.max(10);
            self.tabs.clear();
            self.spawn_tab(rows, cols, None)?;
            self.status_notice = "Respawned fresh shell session".into();
            return Ok(());
        }
        self.tabs.remove(self.active_tab);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.sync_pty_sizes();
        Ok(())
    }

    fn sync_pty_sizes(&mut self) {
        let rows = self.last_term_inner.height.max(4);
        let cols = self.last_term_inner.width.max(10);
        for tab in &mut self.tabs {
            if tab.screen.rows() != rows || tab.screen.cols() != cols {
                tab.screen.resize(rows, cols);
                tab.pty.resize(rows, cols);
            }
        }
    }

    fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        self.tabs.get_mut(self.active_tab)
    }

    fn push_cortex_log(&mut self, tag: &str, msg: &str) {
        for line in msg.lines() {
            if self.cortex_logs.len() >= 500 {
                self.cortex_logs.pop_front();
            }
            self.cortex_logs.push_back((tag.to_string(), line.to_string()));
        }
        self.cortex_scroll = 0;
    }

    fn handle_pty_event(&mut self, ev: PtyEvent) {
        match ev {
            PtyEvent::Output { tab_id, bytes } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.parser.feed(&mut tab.screen, &bytes);
                    if !tab.screen.outgoing_replies.is_empty() {
                        let replies: Vec<Vec<u8>> =
                            tab.screen.outgoing_replies.drain(..).collect();
                        for reply in replies {
                            let _ = tab.pty.write_all(&reply);
                        }
                    }
                }
            }
            PtyEvent::Exited { tab_id, code } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.pty.mark_exited(code);
                    tab.exited = Some(code.unwrap_or(0));
                    let msg = format!(
                        "\r\n\x1b[33m[Process exited ({}) — Press Enter to restart or Alt+W to close]\x1b[0m\r\n",
                        code.unwrap_or(0)
                    );
                    tab.parser.feed(&mut tab.screen, msg.as_bytes());
                }
            }
        }
    }

    fn handle_daemon_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::Vitals(mut v) => {
                if v.cluster_nodes == 0 && self.vitals.cluster_nodes > 0 {
                    v.cluster_nodes = self.vitals.cluster_nodes;
                }
                if v.resonance == 0.0 && self.vitals.resonance > 0.0 {
                    v.resonance = self.vitals.resonance;
                }
                if v.active_vmos == 0 && self.vitals.active_vmos > 0 {
                    v.active_vmos = self.vitals.active_vmos;
                }
                self.vitals = v;
            }
            DaemonEvent::StreamChunk(chunk) => {
                self.stream_partial.push_str(&chunk);
                while let Some(pos) = self.stream_partial.find('\n') {
                    let line = self.stream_partial[..pos].to_string();
                    self.stream_partial.drain(..=pos);
                    self.push_cortex_log("CORTEX", &line);
                }
            }
            DaemonEvent::LogLine { tag, message } => {
                if !self.stream_partial.is_empty() {
                    let tail = std::mem::take(&mut self.stream_partial);
                    self.push_cortex_log("CORTEX", &tail);
                }
                self.push_cortex_log(&tag, &message);
            }
            DaemonEvent::DispatchResult { ok, message } => {
                self.status_notice = message.clone();
                self.push_cortex_log(if ok { "OK" } else { "ERR" }, &message);
            }
        }
    }

    fn handle_crossterm_event(&mut self, ev: Event) -> Result<()> {
        match ev {
            Event::Key(key) => self.handle_key(key)?,
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Paste(text) => self.handle_paste(&text),
            Event::Resize(_, _) => {}
            Event::FocusGained | Event::FocusLost => {}
        }
        Ok(())
    }

    fn handle_paste(&mut self, text: &str) {
        match self.focus {
            Focus::Terminal => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.screen.reset_scroll_view();
                    let payload = encode_paste(text, tab.screen.bracketed_paste);
                    let _ = tab.pty.write_all(&payload);
                }
            }
            Focus::CortexInput => {
                let single_line = text.replace(['\r', '\n'], " ");
                self.input_buf.insert_str(self.input_cursor, &single_line);
                self.input_cursor += single_line.len();
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        if matches!(key.kind, KeyEventKind::Release) {
            return Ok(());
        }

        if self.show_help {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('h')
            ) {
                self.show_help = false;
            }
            return Ok(());
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if self.prefix_mode {
            self.prefix_mode = false;
            match key.code {
                KeyCode::Char('g') if ctrl => {
                    if let Some(tab) = self.active_tab_mut() {
                        let _ = tab.pty.write_all(&[0x07]);
                    }
                    self.status_notice = "Sent literal ^G to PTY".into();
                }
                KeyCode::Char('h') | KeyCode::Char('?') => {
                    self.show_help = true;
                }
                KeyCode::Char('b') => {
                    self.show_sidebar = !self.show_sidebar;
                    if !self.show_sidebar {
                        self.focus = Focus::Terminal;
                    }
                }
                KeyCode::Char('f') | KeyCode::Tab => {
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
                KeyCode::Char('t') | KeyCode::Char('n') => {
                    let rows = self.last_term_inner.height.max(4);
                    let cols = self.last_term_inner.width.max(10);
                    self.spawn_tab(rows, cols, None)?;
                    self.focus = Focus::Terminal;
                    self.status_notice = format!("Opened tab {}", self.tabs.len());
                }
                KeyCode::Char('w') | KeyCode::Char('x') => {
                    self.close_active_tab()?;
                }
                KeyCode::Char('p') | KeyCode::Char('[') | KeyCode::Left => {
                    if !self.tabs.is_empty() {
                        self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
                    }
                }
                KeyCode::Char(']') | KeyCode::Right => {
                    if !self.tabs.is_empty() {
                        self.active_tab = (self.active_tab + 1) % self.tabs.len();
                    }
                }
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
                KeyCode::Char('m') => {
                    self.toggle_mouse_capture();
                }
                KeyCode::Char('c') => {
                    self.copy_active_pane_osc52();
                }
                KeyCode::Char('q') => {
                    self.should_quit = true;
                }
                KeyCode::Esc => {
                    self.status_notice = "Prefix cancelled".into();
                }
                _ => {
                    self.status_notice = "Unknown Ctrl+G key (Ctrl+G h for help)".into();
                }
            }
            return Ok(());
        }

        if ctrl && matches!(key.code, KeyCode::Char('g') | KeyCode::Char('G')) {
            self.prefix_mode = true;
            self.status_notice =
                "PREFIX: h Help | b Sidebar | f Focus | t Tab | w Close | [/] Switch | u/d Scroll | m Mouse | c Copy | q Quit".into();
            return Ok(());
        }

        match key.code {
            KeyCode::F(1) => {
                self.show_help = true;
                return Ok(());
            }
            KeyCode::F(2) => {
                self.show_sidebar = !self.show_sidebar;
                if !self.show_sidebar {
                    self.focus = Focus::Terminal;
                }
                return Ok(());
            }
            KeyCode::F(3) => {
                if !self.show_sidebar {
                    self.show_sidebar = true;
                    self.focus = Focus::CortexInput;
                } else {
                    self.focus = match self.focus {
                        Focus::Terminal => Focus::CortexInput,
                        Focus::CortexInput => Focus::Terminal,
                    };
                }
                return Ok(());
            }
            KeyCode::F(4) => {
                let rows = self.last_term_inner.height.max(4);
                let cols = self.last_term_inner.width.max(10);
                self.spawn_tab(rows, cols, None)?;
                self.focus = Focus::Terminal;
                self.status_notice = format!("Opened tab {}", self.tabs.len());
                return Ok(());
            }
            KeyCode::F(5) => {
                if !self.tabs.is_empty() {
                    self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
                }
                return Ok(());
            }
            KeyCode::F(6) => {
                if !self.tabs.is_empty() {
                    self.active_tab = (self.active_tab + 1) % self.tabs.len();
                }
                return Ok(());
            }
            KeyCode::F(10) => {
                self.should_quit = true;
                return Ok(());
            }
            KeyCode::PageUp if shift => {
                if let Some(tab) = self.active_tab_mut() {
                    let step = (tab.screen.rows() / 2).max(1) as usize;
                    tab.screen.scroll_view_up(step);
                }
                return Ok(());
            }
            KeyCode::PageDown if shift => {
                if let Some(tab) = self.active_tab_mut() {
                    let step = (tab.screen.rows() / 2).max(1) as usize;
                    tab.screen.scroll_view_down(step);
                }
                return Ok(());
            }
            _ => {}
        }

        if alt {
            match key.code {
                KeyCode::Char('q') => {
                    self.should_quit = true;
                    return Ok(());
                }
                KeyCode::Char('b') => {
                    self.show_sidebar = !self.show_sidebar;
                    if !self.show_sidebar {
                        self.focus = Focus::Terminal;
                    }
                    return Ok(());
                }
                KeyCode::Char('m') => {
                    if !self.show_sidebar {
                        self.show_sidebar = true;
                        self.focus = Focus::CortexInput;
                    } else {
                        self.focus = match self.focus {
                            Focus::Terminal => Focus::CortexInput,
                            Focus::CortexInput => Focus::Terminal,
                        };
                    }
                    return Ok(());
                }
                KeyCode::Char('t') => {
                    let rows = self.last_term_inner.height.max(4);
                    let cols = self.last_term_inner.width.max(10);
                    self.spawn_tab(rows, cols, None)?;
                    self.focus = Focus::Terminal;
                    return Ok(());
                }
                KeyCode::Char('w') => {
                    self.close_active_tab()?;
                    return Ok(());
                }
                KeyCode::Left => {
                    if !self.tabs.is_empty() {
                        self.active_tab =
                            (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
                    }
                    return Ok(());
                }
                KeyCode::Right => {
                    if !self.tabs.is_empty() {
                        self.active_tab = (self.active_tab + 1) % self.tabs.len();
                    }
                    return Ok(());
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let idx = (c as usize) - ('1' as usize);
                    if idx < self.tabs.len() {
                        self.active_tab = idx;
                    }
                    return Ok(());
                }
                _ => {}
            }
        }

        match self.focus {
            Focus::Terminal => self.handle_terminal_key(key)?,
            Focus::CortexInput => self.handle_cortex_key(key)?,
        }
        Ok(())
    }

    fn handle_terminal_key(&mut self, key: KeyEvent) -> Result<()> {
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

    fn handle_cortex_key(&mut self, key: KeyEvent) -> Result<()> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.focus = Focus::Terminal;
            }
            KeyCode::Enter => {
                let cmd = self.input_buf.trim().to_string();
                self.input_buf.clear();
                self.input_cursor = 0;
                self.history_idx = None;
                if !cmd.is_empty() {
                    self.input_history.push(cmd.clone());
                    self.execute_cortex_command(cmd);
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.input_buf.clear();
                self.input_cursor = 0;
            }
            KeyCode::Char('a') if ctrl => {
                self.input_cursor = 0;
            }
            KeyCode::Char('e') if ctrl => {
                self.input_cursor = self.input_buf.len();
            }
            KeyCode::Char(c) if !ctrl => {
                self.input_buf.insert(self.input_cursor, c);
                self.input_cursor += c.len_utf8();
            }
            KeyCode::Backspace => {
                if self.input_cursor > 0 {
                    let prev = prev_char_boundary(&self.input_buf, self.input_cursor);
                    self.input_buf.drain(prev..self.input_cursor);
                    self.input_cursor = prev;
                }
            }
            KeyCode::Delete => {
                if self.input_cursor < self.input_buf.len() {
                    let next = next_char_boundary(&self.input_buf, self.input_cursor);
                    self.input_buf.drain(self.input_cursor..next);
                }
            }
            KeyCode::Left => {
                self.input_cursor = prev_char_boundary(&self.input_buf, self.input_cursor);
            }
            KeyCode::Right => {
                self.input_cursor = next_char_boundary(&self.input_buf, self.input_cursor);
            }
            KeyCode::Home => self.input_cursor = 0,
            KeyCode::End => self.input_cursor = self.input_buf.len(),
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
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn execute_cortex_command(&mut self, cmd: String) {
        if cmd == "/clear" {
            self.cortex_logs.clear();
            self.stream_partial.clear();
            self.status_notice = "Cleared Cortex log".into();
            return;
        }
        if cmd == "/help" {
            self.push_cortex_log(
                "HELP",
                "Commands: /clear | /shell <cmd> | /vitals | any mission prompt -> POST /api/task",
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

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        let pos = Position::new(mouse.column, mouse.row);
        if self.last_term_inner.contains(pos) {
            let term_x = self.last_term_inner.x;
            let term_y = self.last_term_inner.y;
            if let Some(tab) = self.active_tab_mut() {
                if tab.screen.mouse_reporting {
                    let rel_x = (mouse.column - term_x) + 1;
                    let rel_y = (mouse.row - term_y) + 1;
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
                    if let Some(s) = seq {
                        let _ = tab.pty.write_all(s.as_bytes());
                        return;
                    }
                }
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.focus = Focus::Terminal;
                    }
                    MouseEventKind::ScrollUp => tab.screen.scroll_view_up(3),
                    MouseEventKind::ScrollDown => tab.screen.scroll_view_down(3),
                    _ => {}
                }
            }
            return;
        }

        if self.last_input_rect.contains(pos) {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                self.focus = Focus::CortexInput;
            }
            return;
        }

        if self.last_sidebar_rect.contains(pos) {
            match mouse.kind {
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

        if self.last_tabs_rect.contains(pos) && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            let rel_x = mouse.column.saturating_sub(self.last_tabs_rect.x) as usize;
            let tab_est = rel_x / 18;
            if tab_est < self.tabs.len() {
                self.active_tab = tab_est;
                self.focus = Focus::Terminal;
            }
        }
    }

    fn toggle_mouse_capture(&mut self) {
        let mut out = stdout();
        if self.mouse_capture {
            let _ = out.execute(DisableMouseCapture);
            self.mouse_capture = false;
            self.status_notice = "Mouse capture OFF (native drag-copy enabled)".into();
        } else {
            let _ = out.execute(EnableMouseCapture);
            self.mouse_capture = true;
            self.status_notice = "Mouse capture ON (wheel & pane clicks enabled)".into();
        }
    }

    fn copy_active_pane_osc52(&mut self) {
        let text = match self.focus {
            Focus::Terminal => {
                let mut lines: Vec<String> = self
                    .tabs
                    .get(self.active_tab)
                    .map(|t| {
                        t.screen
                            .visible_rows()
                            .into_iter()
                            .map(|row| {
                                let s: String = row.into_iter().map(|c| c.ch).collect();
                                s.trim_end().to_string()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                while lines.last().is_some_and(|l| l.is_empty()) {
                    lines.pop();
                }
                lines.join("\n")
            }
            Focus::CortexInput => {
                let start = self.cortex_logs.len().saturating_sub(50);
                self.cortex_logs
                    .iter()
                    .skip(start)
                    .map(|(tag, msg)| format!("[{}] {}", tag, msg))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        if text.is_empty() {
            self.status_notice = "Nothing to copy".into();
            return;
        }
        let line_count = text.lines().count();
        let b64 = base64_encode(text.as_bytes());
        let osc = format!("\x1b]52;c;{}\x07", b64);
        let mut out = stdout();
        let _ = std::io::Write::write_all(&mut out, osc.as_bytes());
        let _ = std::io::Write::flush(&mut out);
        self.status_notice = format!("Copied {} line(s) to clipboard (OSC 52)", line_count);
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    out
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 {
        i -= 1;
        if s.is_char_boundary(i) {
            return i;
        }
    }
    0
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn render_screen_lines(screen: &ScreenBuffer) -> Vec<Line<'static>> {
    let visible = screen.visible_rows();
    let mut lines = Vec::with_capacity(visible.len());
    for row in visible {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cur_style: Option<CellStyle> = None;
        let mut run = String::new();
        for cell in row {
            if cur_style == Some(cell.style) {
                run.push(cell.ch);
            } else {
                if !run.is_empty() {
                    if let Some(st) = cur_style {
                        spans.push(Span::styled(std::mem::take(&mut run), st.to_ratatui()));
                    }
                }
                cur_style = Some(cell.style);
                run.push(cell.ch);
            }
        }
        if !run.is_empty() {
            if let Some(st) = cur_style {
                spans.push(Span::styled(run, st.to_ratatui()));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_DARK)), area);

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, app, outer[0]);

    if app.show_sidebar {
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(66), Constraint::Percentage(34)])
            .split(outer[1]);
        draw_terminal_pane(frame, app, body[0]);
        draw_sidebar(frame, app, body[1]);
    } else {
        app.last_sidebar_rect = Rect::default();
        app.last_input_rect = Rect::default();
        draw_terminal_pane(frame, app, outer[1]);
    }

    draw_footer(frame, app, outer[2]);

    if app.show_help {
        draw_help_modal(frame, area);
    }
}

fn draw_header(frame: &mut Frame, app: &mut App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(24), Constraint::Length(48)])
        .split(area);

    app.last_tabs_rect = cols[0];

    let tab_titles: Vec<Line> = app
        .tabs
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let cwd_short = t
                .pty
                .current_cwd()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| t.screen.title.clone());
            let suffix = if let Some(code) = t.exited {
                format!(" [exit {}]", code)
            } else {
                String::new()
            };
            let label = format!(" {}: {}{} ", idx + 1, cwd_short, suffix);
            Line::from(label)
        })
        .collect();

    let tabs_widget = Tabs::new(tab_titles)
        .select(app.active_tab)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_DIM))
                .title(Span::styled(
                    " NEXUS TERMINAL v4.0 ",
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                )),
        )
        .style(Style::default().fg(MUTED))
        .highlight_style(Style::default().fg(GREEN).add_modifier(Modifier::BOLD));
    frame.render_widget(tabs_widget, cols[0]);

    let status_dot = if app.vitals.daemon_online {
        Span::styled("● DAEMON ONLINE", Style::default().fg(GREEN).add_modifier(Modifier::BOLD))
    } else {
        Span::styled("○ DAEMON OFFLINE", Style::default().fg(RED).add_modifier(Modifier::BOLD))
    };
    let vitals_line = Line::from(vec![
        Span::raw(" "),
        status_dot,
        Span::styled(
            format!(
                " │ CPU {:>4.1}% │ RAM {:.1}/{:.0}G",
                app.vitals.cpu_load, app.vitals.ram_gb, app.vitals.total_ram_gb
            ),
            Style::default().fg(TEXT),
        ),
    ]);
    let vitals_block = Paragraph::new(vitals_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_DIM))
            .title(Span::styled(" Telemetry ", Style::default().fg(MUTED))),
    );
    frame.render_widget(vitals_block, cols[1]);
}

fn draw_terminal_pane(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Terminal;
    let border_col = if focused { BORDER_ACTIVE } else { BORDER_DIM };

    let (title_text, scroll_badge, alt_badge) = if let Some(tab) = app.tabs.get(app.active_tab) {
        let cwd = tab
            .pty
            .current_cwd()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| tab.screen.title.clone());
        let sb = if tab.screen.scroll_offset() > 0 {
            format!(" [SCROLL -{} / {}] ", tab.screen.scroll_offset(), tab.screen.scrollback_len())
        } else {
            String::new()
        };
        let alt = if tab.screen.in_alt_screen { " [ALT] " } else { "" };
        (format!(" Shell #{} — {} ", tab.id, cwd), sb, alt.to_string())
    } else {
        (" Shell ".to_string(), String::new(), String::new())
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_col))
        .title(Span::styled(
            title_text,
            Style::default()
                .fg(if focused { CYAN } else { MUTED })
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(vec![
            Span::styled(alt_badge, Style::default().fg(AMBER)),
            Span::styled(scroll_badge, Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
        ]));

    let inner = block.inner(area);
    app.last_term_inner = inner;
    app.sync_pty_sizes();

    let lines = app
        .tabs
        .get(app.active_tab)
        .map(|t| render_screen_lines(&t.screen))
        .unwrap_or_default();

    frame.render_widget(Paragraph::new(lines).block(block), area);

    if focused && !app.show_help && inner.width > 0 && inner.height > 0 {
        if let Some(tab) = app.tabs.get(app.active_tab) {
            if tab.screen.cursor_visible && tab.screen.scroll_offset() == 0 {
                let (cr, cc) = tab.screen.cursor();
                let x = inner.x + cc.min(inner.width.saturating_sub(1));
                let y = inner.y + cr.min(inner.height.saturating_sub(1));
                frame.set_cursor_position(Position::new(x, y));
            }
        }
    }
}

fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect) {
    app.last_sidebar_rect = area;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5),
            Constraint::Min(6),
            Constraint::Length(4),
        ])
        .split(area);

    let cpu_pct = app.vitals.cpu_load.round().clamp(0.0, 100.0) as u16;
    let gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_DIM))
                .title(Span::styled(
                    format!(
                        " Substrate │ {:.0}°C │ R{:.2} │ V{} │ N{} ",
                        app.vitals.temperature,
                        app.vitals.resonance,
                        app.vitals.active_vmos,
                        app.vitals.cluster_nodes
                    ),
                    Style::default().fg(CYAN),
                )),
        )
        .gauge_style(Style::default().fg(if cpu_pct > 85 { RED } else { GREEN }).bg(Color::Rgb(22, 30, 38)))
        .percent(cpu_pct)
        .label(format!(
            "CPU {:.1}%  |  RAM {:.2}/{:.1} GB",
            app.vitals.cpu_load, app.vitals.ram_gb, app.vitals.total_ram_gb
        ));
    frame.render_widget(gauge, chunks[0]);

    let log_height = chunks[1].height.saturating_sub(2) as usize;
    let mut all_lines: Vec<Line> = app
        .cortex_logs
        .iter()
        .map(|(tag, msg)| {
            let tag_color = match tag.as_str() {
                "ERR" => RED,
                "OK" | "UPLINK" => GREEN,
                "CORTEX" => CYAN,
                "PROMPT" => AMBER,
                "THOUGHT" => Color::Rgb(170, 140, 255),
                _ => MUTED,
            };
            Line::from(vec![
                Span::styled(
                    format!("[{}] ", tag),
                    Style::default().fg(tag_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(msg.clone(), Style::default().fg(TEXT)),
            ])
        })
        .collect();

    if !app.stream_partial.is_empty() {
        all_lines.push(Line::from(vec![
            Span::styled("[CORTEX] ", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(app.stream_partial.clone(), Style::default().fg(TEXT)),
        ]));
    }

    let total = all_lines.len();
    let clamped_scroll = app.cortex_scroll.min(total.saturating_sub(log_height));
    let end = total.saturating_sub(clamped_scroll);
    let start = end.saturating_sub(log_height);
    let visible_logs: Vec<Line> = all_lines[start..end].to_vec();

    let log_widget = Paragraph::new(visible_logs)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_DIM))
                .title(Span::styled(" Cortex Stream ", Style::default().fg(CYAN))),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(log_widget, chunks[1]);

    app.last_input_rect = chunks[2];
    let input_focused = app.focus == Focus::CortexInput;
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if input_focused { BORDER_ACTIVE } else { BORDER_DIM }))
        .title(Span::styled(
            if input_focused {
                " Cortex Directive (Enter submit | Esc -> Shell) "
            } else {
                " Cortex Directive (Ctrl+G f to focus) "
            },
            Style::default().fg(if input_focused { GREEN } else { MUTED }),
        ));
    let input_inner = input_block.inner(chunks[2]);
    let display_text = if app.input_buf.is_empty() && !input_focused {
        Span::styled("Type directive or /help ...", Style::default().fg(MUTED))
    } else {
        Span::styled(format!("> {}", app.input_buf), Style::default().fg(TEXT))
    };
    frame.render_widget(Paragraph::new(Line::from(display_text)).block(input_block), chunks[2]);

    if input_focused && !app.show_help && input_inner.width > 2 {
        let prefix_chars = app.input_buf[..app.input_cursor.min(app.input_buf.len())]
            .chars()
            .count() as u16;
        let cx = input_inner.x + (2 + prefix_chars).min(input_inner.width - 1);
        let cy = input_inner.y;
        frame.set_cursor_position(Position::new(cx, cy));
    }
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let focus_label = if app.prefix_mode {
        " CTRL+G ... "
    } else {
        match app.focus {
            Focus::Terminal => " SHELL PTY ",
            Focus::CortexInput => " CORTEX INPUT ",
        }
    };
    let mouse_badge = if app.mouse_capture { " MOUSE:ON " } else { " MOUSE:OFF " };
    let line = Line::from(vec![
        Span::styled(
            focus_label,
            Style::default()
                .fg(BG_DARK)
                .bg(if app.prefix_mode {
                    AMBER
                } else if app.focus == Focus::Terminal {
                    CYAN
                } else {
                    GREEN
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            mouse_badge,
            Style::default()
                .fg(BG_DARK)
                .bg(if app.mouse_capture { AMBER } else { MUTED })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " Ctrl+G: h Help │ b Sidebar │ f Focus │ t Tab │ m Mouse │ c Copy │ q Quit │ ",
            Style::default().fg(MUTED),
        ),
        Span::styled(&app.status_notice, Style::default().fg(TEXT)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_help_modal(frame: &mut Frame, area: Rect) {
    let w = 72.min(area.width.saturating_sub(4));
    let h = 21.min(area.height.saturating_sub(4));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    frame.render_widget(Clear, popup);
    let help_lines = vec![
        Line::from(Span::styled(" Operational Terminal Keybindings (SSH / Crostini Safe)", Style::default().fg(CYAN).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from("  Ctrl+G h / F1         Toggle this Help overlay"),
        Line::from("  Ctrl+G b / Alt+B      Toggle Cortex Telemetry & Prompt Sidebar"),
        Line::from("  Ctrl+G f / Tab        Switch Focus: Shell PTY <-> Cortex Directive"),
        Line::from("  Ctrl+G t / Alt+T      Open New Shell Tab (inherits cwd)"),
        Line::from("  Ctrl+G [ / ]          Previous / Next Shell Tab (or Ctrl+G 1..9)"),
        Line::from("  Ctrl+G w / Alt+W      Close current Shell Tab"),
        Line::from("  Ctrl+G u / d          Scroll buffer Up / Down (also Shift+PgUp/Dn)"),
        Line::from("  Ctrl+G m              Toggle Mouse Capture (OFF = native drag-copy)"),
        Line::from("  Ctrl+G c              Copy active pane text to clipboard (OSC 52)"),
        Line::from("  Ctrl+G Ctrl+G         Send literal Ctrl+G to active shell PTY"),
        Line::from("  Ctrl+G q / Alt+Q      Exit NEXUS Terminal cleanly"),
        Line::from(""),
        Line::from(Span::styled("  Mouse capture starts OFF so terminal drag-select & Ctrl+Shift+C/V", Style::default().fg(GREEN))),
        Line::from(Span::styled("  work out of the box over Crostini SSH.", Style::default().fg(GREEN))),
        Line::from(""),
        Line::from(Span::styled("  Press Esc, Enter, or h to close.", Style::default().fg(AMBER))),
    ];
    let modal = Paragraph::new(help_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(CYAN))
            .style(Style::default().bg(Color::Rgb(14, 20, 26)))
            .title(Span::styled(" NEXUS TERMINAL HELP ", Style::default().fg(GREEN).add_modifier(Modifier::BOLD))),
    );
    frame.render_widget(modal, popup);
}

pub async fn run_tui(cfg: TuiConfig) -> Result<()> {
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut out = stdout();
        let _ = out.execute(DisableBracketedPaste);
        let _ = out.execute(DisableMouseCapture);
        let _ = disable_raw_mode();
        let _ = out.execute(LeaveAlternateScreen);
        let _ = out.execute(Show);
        orig_hook(info);
    }));

    let _guard = TerminalGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let size = terminal.size()?;

    let (pty_tx, mut pty_rx): (UnboundedSender<PtyEvent>, UnboundedReceiver<PtyEvent>) =
        unbounded_channel();
    let (daemon_tx, mut daemon_rx): (UnboundedSender<DaemonEvent>, UnboundedReceiver<DaemonEvent>) =
        unbounded_channel();
    let (input_tx, mut input_rx): (UnboundedSender<Event>, UnboundedReceiver<Event>) =
        unbounded_channel();

    let daemon_cfg = DaemonConfig::discover(cfg.api_url.clone());
    spawn_daemon_bridge(daemon_cfg.clone(), daemon_tx.clone());

    let stop_input = Arc::new(AtomicBool::new(false));
    let stop_input_thread = stop_input.clone();
    let input_handle = std::thread::Builder::new()
        .name("tui-input-reader".into())
        .spawn(move || {
            while !stop_input_thread.load(Ordering::Relaxed) {
                match event::poll(Duration::from_millis(25)) {
                    Ok(true) => {
                        if let Ok(ev) = event::read() {
                            if input_tx.send(ev).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })?;

    let init_cols = ((size.width as u32 * 66) / 100).max(20) as u16;
    let init_rows = size.height.saturating_sub(6).max(6);
    let mut app = App::new(cfg, daemon_cfg, pty_tx, daemon_tx, init_rows, init_cols)?;

    let mut dirty = true;
    while !app.should_quit {
        if dirty {
            terminal.draw(|f| draw(f, &mut app))?;
            dirty = false;
        }

        tokio::select! {
            Some(ev) = pty_rx.recv() => {
                app.handle_pty_event(ev);
                while let Ok(more) = pty_rx.try_recv() {
                    app.handle_pty_event(more);
                }
                dirty = true;
            }
            Some(dev) = daemon_rx.recv() => {
                app.handle_daemon_event(dev);
                while let Ok(more) = daemon_rx.try_recv() {
                    app.handle_daemon_event(more);
                }
                dirty = true;
            }
            Some(iev) = input_rx.recv() => {
                app.handle_crossterm_event(iev)?;
                while let Ok(more) = input_rx.try_recv() {
                    app.handle_crossterm_event(more)?;
                }
                dirty = true;
            }
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if let Some(tab) = app.active_tab_mut() {
                    let was_exited = tab.exited.is_some();
                    if !was_exited && !tab.pty.is_alive() {
                        let code = tab.pty.exit_code();
                        tab.exited = Some(code.unwrap_or(0));
                        dirty = true;
                    }
                }
            }
        }
    }

    stop_input.store(true, Ordering::Relaxed);
    let _ = input_handle.join();
    let _ = io::Write::flush(&mut stdout());
    Ok(())
}
