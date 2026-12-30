mod args;
mod draw;
mod keyboard;
mod mouse;
mod selection;

pub use args::{parse_tui_args, print_tui_help, TuiArgResult, TuiConfig};

use crate::daemon_client::{spawn_daemon_bridge, DaemonConfig, DaemonEvent, VitalsSnapshot};
use crate::parser::TerminalParser;
use crate::pty::{PtyEvent, PtySession};
use crate::screen::ScreenBuffer;
use anyhow::Result;
use crossterm::{
    cursor::Show,
    event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event},
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    ExecutableCommand,
};
use draw::draw;
use ratatui::{backend::CrosstermBackend, layout::Rect, Terminal};
use std::collections::VecDeque;
use std::io::{self, stdout};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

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
        out.execute(EnableMouseCapture)?;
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
    last_input_inner: Rect,
    last_tabs_rect: Rect,
    input_scroll: usize,
    input_sel_anchor: Option<usize>,
    input_dragging: bool,
    last_input_click: Option<(Instant, u16, u16, u8)>,
    clipboard: String,
    term_sel: Option<((u16, u16), (u16, u16))>,
    term_dragging: bool,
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
            mouse_capture: true,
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
            status_notice: "Ready | Ctrl+G h Help | Mouse ON (Shift+drag for host)".into(),
            pty_tx,
            daemon_tx,
            last_term_inner: Rect::new(1, 4, initial_cols.max(20), initial_rows.max(8)),
            last_sidebar_rect: Rect::default(),
            last_input_rect: Rect::default(),
            last_input_inner: Rect::default(),
            last_tabs_rect: Rect::default(),
            input_scroll: 0,
            input_sel_anchor: None,
            input_dragging: false,
            last_input_click: None,
            clipboard: String::new(),
            term_sel: None,
            term_dragging: false,
        };
        app.push_cortex_log(
            "SYS",
            "AthenaFusionX TUI online. Mouse ON: click/drag/paste Directive box (Ctrl+G m toggles).",
        );
        app.spawn_tab(initial_rows, initial_cols, None)?;
        Ok(app)
    }

    fn spawn_tab(&mut self, rows: u16, cols: u16, cwd_override: Option<PathBuf>) -> Result<()> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let cwd = cwd_override
            .or_else(|| self.tabs.get(self.active_tab).and_then(|t| t.pty.current_cwd()))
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
                            std::mem::take(&mut tab.screen.outgoing_replies);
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
    let input_handle =
        std::thread::Builder::new().name("tui-input-reader".into()).spawn(move || {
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
