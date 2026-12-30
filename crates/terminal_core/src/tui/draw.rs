use super::selection::{directive_cursor_pos, render_screen_lines};
use super::{App, Focus};
use ratatui::{
    layout::{Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Gauge, Paragraph, Tabs, Wrap},
    Frame,
};

pub(super) const BG_DARK: Color = Color::Rgb(10, 14, 18);
pub(super) const BORDER_DIM: Color = Color::Rgb(42, 60, 74);
pub(super) const BORDER_ACTIVE: Color = Color::Rgb(0, 221, 255);
pub(super) const CYAN: Color = Color::Rgb(0, 221, 255);
pub(super) const GREEN: Color = Color::Rgb(0, 255, 136);
pub(super) const AMBER: Color = Color::Rgb(255, 184, 56);
pub(super) const RED: Color = Color::Rgb(255, 76, 106);
pub(super) const MUTED: Color = Color::Rgb(126, 144, 160);
pub(super) const TEXT: Color = Color::Rgb(220, 232, 240);

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_DARK)), area);

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(8), Constraint::Length(1)])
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
        app.last_input_inner = Rect::default();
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
            let suffix =
                if let Some(code) = t.exited { format!(" [exit {}]", code) } else { String::new() };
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
            Style::default().fg(if focused { CYAN } else { MUTED }).add_modifier(Modifier::BOLD),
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
        .map(|t| render_screen_lines(&t.screen, app.term_sel))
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
        .constraints([Constraint::Length(5), Constraint::Min(5), Constraint::Length(5)])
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
        .gauge_style(
            Style::default().fg(if cpu_pct > 85 { RED } else { GREEN }).bg(Color::Rgb(22, 30, 38)),
        )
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
    app.last_input_inner = input_inner;

    let inner_w = input_inner.width.max(1) as usize;
    let inner_h = input_inner.height.max(1) as usize;
    let avail = inner_w.saturating_sub(2).max(1);
    let sel_range = app.directive_selection();

    let (display_lines, cur_row, cur_col) = if app.input_buf.is_empty() && !input_focused {
        (
            vec![Line::from(Span::styled(
                "Type directive or /help ...",
                Style::default().fg(MUTED),
            ))],
            0usize,
            2usize,
        )
    } else {
        let chars: Vec<(usize, char)> = app.input_buf.char_indices().collect();
        let total_rows = (chars.len() / avail) + 1;
        let max_scroll = total_rows.saturating_sub(inner_h);
        if app.input_scroll > max_scroll {
            app.input_scroll = max_scroll;
        }
        let (cr, cc) = directive_cursor_pos(&app.input_buf, app.input_cursor, inner_w);
        let end_row = (app.input_scroll + inner_h).min(total_rows);
        let mut lines = Vec::with_capacity(end_row.saturating_sub(app.input_scroll));
        for row_idx in app.input_scroll..end_row {
            let mut spans = Vec::new();
            if row_idx == 0 {
                spans.push(Span::styled("> ", Style::default().fg(GREEN)));
            } else {
                spans.push(Span::raw("  "));
            }
            let c_start = row_idx * avail;
            let c_end = ((row_idx + 1) * avail).min(chars.len());
            if c_start < c_end {
                let mut cur_sel: Option<bool> = None;
                let mut run = String::new();
                for &(b_idx, ch) in &chars[c_start..c_end] {
                    let is_sel = sel_range.is_some_and(|(lo, hi)| b_idx >= lo && b_idx < hi);
                    if cur_sel == Some(is_sel) {
                        run.push(ch);
                    } else {
                        if !run.is_empty() {
                            let st = if cur_sel == Some(true) {
                                Style::default().fg(BG_DARK).bg(CYAN).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(TEXT)
                            };
                            spans.push(Span::styled(std::mem::take(&mut run), st));
                        }
                        cur_sel = Some(is_sel);
                        run.push(ch);
                    }
                }
                if !run.is_empty() {
                    let st = if cur_sel == Some(true) {
                        Style::default().fg(BG_DARK).bg(CYAN).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(TEXT)
                    };
                    spans.push(Span::styled(run, st));
                }
            }
            lines.push(Line::from(spans));
        }
        (lines, cr, cc)
    };

    frame.render_widget(Paragraph::new(display_lines).block(input_block), chunks[2]);

    if input_focused
        && !app.show_help
        && input_inner.width > 2
        && cur_row >= app.input_scroll
        && cur_row < app.input_scroll + inner_h
    {
        let cx = input_inner.x + (cur_col as u16).min(input_inner.width - 1);
        let cy = input_inner.y + (cur_row - app.input_scroll) as u16;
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
        Line::from(Span::styled(
            " Operational Terminal Keybindings (SSH / Crostini Safe)",
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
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
        Line::from(Span::styled(
            "  Mouse ON: click/drag/2x-click Directive or Shell to copy (OSC 52);",
            Style::default().fg(GREEN),
        )),
        Line::from(Span::styled(
            "  Ctrl+Shift+V or Shift+RightClick pastes from host over Crostini SSH.",
            Style::default().fg(GREEN),
        )),
        Line::from(""),
        Line::from(Span::styled("  Press Esc, Enter, or h to close.", Style::default().fg(AMBER))),
    ];
    let modal = Paragraph::new(help_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(CYAN))
            .style(Style::default().bg(Color::Rgb(14, 20, 26)))
            .title(Span::styled(
                " NEXUS TERMINAL HELP ",
                Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(modal, popup);
}

