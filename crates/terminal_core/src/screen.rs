use crate::color::TermColor;
use ratatui::style::{Modifier, Style};
use std::collections::VecDeque;

const DEFAULT_MAX_SCROLLBACK: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg: TermColor,
    pub bg: TermColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

impl CellStyle {
    pub fn to_ratatui(self) -> Style {
        let mut style = Style::default()
            .fg(self.fg.to_ratatui())
            .bg(self.bg.to_ratatui());
        if self.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.dim {
            style = style.add_modifier(Modifier::DIM);
        }
        if self.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if self.underline {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        if self.inverse {
            style = style.add_modifier(Modifier::REVERSED);
        }
        style
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: CellStyle,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SavedCursor {
    row: u16,
    col: u16,
    style: CellStyle,
    pending_wrap: bool,
    origin_mode: bool,
}

#[derive(Debug)]
pub struct ScreenBuffer {
    rows: u16,
    cols: u16,
    grid: Vec<Vec<Cell>>,
    alt_grid: Option<Vec<Vec<Cell>>>,
    scrollback: VecDeque<Vec<Cell>>,
    max_scrollback: usize,
    scroll_view_offset: usize,
    cursor_row: u16,
    cursor_col: u16,
    pending_wrap: bool,
    saved_primary: SavedCursor,
    saved_alt: SavedCursor,
    alt_entry_cursor: Option<(u16, u16, CellStyle, bool)>,
    pub style: CellStyle,
    scroll_top: u16,
    scroll_bottom: u16,
    pub in_alt_screen: bool,
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub auto_wrap: bool,
    pub origin_mode: bool,
    pub mouse_reporting: bool,
    pub mouse_sgr: bool,
    pub title: String,
    pub outgoing_replies: Vec<Vec<u8>>,
}

impl ScreenBuffer {
    pub fn new(rows: u16, cols: u16) -> Self {
        let rows = rows.max(2);
        let cols = cols.max(2);
        let grid = vec![vec![Cell::default(); cols as usize]; rows as usize];
        Self {
            rows,
            cols,
            grid,
            alt_grid: None,
            scrollback: VecDeque::new(),
            max_scrollback: DEFAULT_MAX_SCROLLBACK,
            scroll_view_offset: 0,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            saved_primary: SavedCursor::default(),
            saved_alt: SavedCursor::default(),
            alt_entry_cursor: None,
            style: CellStyle::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            in_alt_screen: false,
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            auto_wrap: true,
            origin_mode: false,
            mouse_reporting: false,
            mouse_sgr: false,
            title: String::from("shell"),
            outgoing_replies: Vec::new(),
        }
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn cursor(&self) -> (u16, u16) {
        (self.cursor_row, self.cursor_col)
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_view_offset
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    pub fn scroll_view_up(&mut self, lines: usize) {
        if self.in_alt_screen {
            return;
        }
        self.scroll_view_offset =
            self.scroll_view_offset.saturating_add(lines).min(self.scrollback.len());
    }

    pub fn scroll_view_down(&mut self, lines: usize) {
        self.scroll_view_offset = self.scroll_view_offset.saturating_sub(lines);
    }

    pub fn reset_scroll_view(&mut self) {
        self.scroll_view_offset = 0;
    }

    fn blank_cell(&self) -> Cell {
        Cell {
            ch: ' ',
            style: CellStyle {
                bg: self.style.bg,
                ..CellStyle::default()
            },
        }
    }

    fn blank_row(&self, cols: u16) -> Vec<Cell> {
        vec![self.blank_cell(); cols as usize]
    }

    pub fn resize(&mut self, new_rows: u16, new_cols: u16) {
        let new_rows = new_rows.max(2);
        let new_cols = new_cols.max(2);
        if new_rows == self.rows && new_cols == self.cols {
            return;
        }

        if !self.in_alt_screen && new_rows < self.rows && self.cursor_row >= new_rows {
            let push_count = (self.cursor_row - new_rows + 1) as usize;
            let count = push_count.min(self.grid.len());
            let drained: Vec<Vec<Cell>> = self.grid.drain(..count).collect();
            for row in drained {
                self.push_scrollback_row(row);
            }
            self.cursor_row = self.cursor_row.saturating_sub(count as u16);
        }

        let mut resized = vec![vec![Cell::default(); new_cols as usize]; new_rows as usize];
        for (r, dst_row) in resized.iter_mut().enumerate() {
            if let Some(src_row) = self.grid.get(r) {
                let copy_len = src_row.len().min(new_cols as usize);
                dst_row[..copy_len].copy_from_slice(&src_row[..copy_len]);
            }
        }
        self.grid = resized;
        self.rows = new_rows;
        self.cols = new_cols;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor_row = self.cursor_row.min(new_rows - 1);
        self.cursor_col = self.cursor_col.min(new_cols - 1);
        self.pending_wrap = false;
        self.scroll_view_offset = self.scroll_view_offset.min(self.scrollback.len());
    }

    fn push_scrollback_row(&mut self, row: Vec<Cell>) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() >= self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(row);
    }

    pub fn put_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        if self.pending_wrap {
            if self.auto_wrap {
                self.cursor_col = 0;
                self.line_feed();
            }
            self.pending_wrap = false;
        }
        let r = self.cursor_row as usize;
        let c = self.cursor_col as usize;
        if let Some(cell) = self.grid.get_mut(r).and_then(|row| row.get_mut(c)) {
            *cell = Cell {
                ch,
                style: self.style,
            };
        }
        if self.cursor_col + 1 >= self.cols {
            if self.auto_wrap {
                self.pending_wrap = true;
            }
        } else {
            self.cursor_col += 1;
        }
    }

    pub fn carriage_return(&mut self) {
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    pub fn backspace(&mut self) {
        self.pending_wrap = false;
        self.cursor_col = self.cursor_col.saturating_sub(1);
    }

    pub fn tab(&mut self) {
        self.pending_wrap = false;
        let next = ((self.cursor_col / 8) + 1) * 8;
        self.cursor_col = next.min(self.cols - 1);
    }

    pub fn line_feed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up_region(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    pub fn reverse_index(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_down_region(1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    pub fn scroll_up_region(&mut self, count: u16) {
        let top = self.scroll_top as usize;
        let bottom = (self.scroll_bottom as usize).min(self.grid.len().saturating_sub(1));
        if top > bottom {
            return;
        }
        let span = bottom - top + 1;
        let n = (count.max(1) as usize).min(span);
        for _ in 0..n {
            let removed = self.grid.remove(top);
            if !self.in_alt_screen && top == 0 {
                self.push_scrollback_row(removed);
            }
            let blank = self.blank_row(self.cols);
            self.grid.insert(bottom, blank);
        }
    }

    pub fn scroll_down_region(&mut self, count: u16) {
        let top = self.scroll_top as usize;
        let bottom = (self.scroll_bottom as usize).min(self.grid.len().saturating_sub(1));
        if top > bottom {
            return;
        }
        let span = bottom - top + 1;
        let n = (count.max(1) as usize).min(span);
        for _ in 0..n {
            self.grid.remove(bottom);
            let blank = self.blank_row(self.cols);
            self.grid.insert(top, blank);
        }
    }

    pub fn set_scroll_region(&mut self, top_1based: u16, bottom_1based: u16) {
        let top = top_1based.saturating_sub(1).min(self.rows - 1);
        let bottom = if bottom_1based == 0 {
            self.rows - 1
        } else {
            bottom_1based.saturating_sub(1).min(self.rows - 1)
        };
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
        self.move_cursor_to(1, 1);
    }

    pub fn move_cursor_to(&mut self, row_1based: u16, col_1based: u16) {
        self.pending_wrap = false;
        let base_row = if self.origin_mode { self.scroll_top } else { 0 };
        let max_row = if self.origin_mode {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        let target_row = base_row.saturating_add(row_1based.saturating_sub(1));
        self.cursor_row = target_row.min(max_row);
        self.cursor_col = col_1based.saturating_sub(1).min(self.cols - 1);
    }

    pub fn move_cursor_rel(&mut self, d_row: i32, d_col: i32) {
        self.pending_wrap = false;
        let min_r = if self.origin_mode {
            self.scroll_top as i32
        } else {
            0
        };
        let max_r = if self.origin_mode {
            self.scroll_bottom as i32
        } else {
            (self.rows - 1) as i32
        };
        let r = (self.cursor_row as i32 + d_row).clamp(min_r, max_r);
        let c = (self.cursor_col as i32 + d_col).clamp(0, (self.cols - 1) as i32);
        self.cursor_row = r as u16;
        self.cursor_col = c as u16;
    }

    pub fn erase_display(&mut self, mode: u16) {
        let blank = self.blank_cell();
        match mode {
            0 => {
                self.erase_line(0);
                for r in (self.cursor_row as usize + 1)..(self.rows as usize) {
                    if let Some(row) = self.grid.get_mut(r) {
                        row.fill(blank);
                    }
                }
            }
            1 => {
                for r in 0..(self.cursor_row as usize) {
                    if let Some(row) = self.grid.get_mut(r) {
                        row.fill(blank);
                    }
                }
                self.erase_line(1);
            }
            2 => {
                for row in &mut self.grid {
                    row.fill(blank);
                }
            }
            3 => {
                for row in &mut self.grid {
                    row.fill(blank);
                }
                if !self.in_alt_screen {
                    self.scrollback.clear();
                    self.scroll_view_offset = 0;
                }
            }
            _ => {}
        }
    }

    pub fn erase_line(&mut self, mode: u16) {
        let blank = self.blank_cell();
        let r = self.cursor_row as usize;
        let c = self.cursor_col as usize;
        if let Some(row) = self.grid.get_mut(r) {
            match mode {
                0 => {
                    for cell in row.iter_mut().skip(c) {
                        *cell = blank;
                    }
                }
                1 => {
                    let end = (c + 1).min(row.len());
                    for cell in row.iter_mut().take(end) {
                        *cell = blank;
                    }
                }
                2 => row.fill(blank),
                _ => {}
            }
        }
    }

    pub fn erase_chars(&mut self, count: u16) {
        let blank = self.blank_cell();
        let r = self.cursor_row as usize;
        let start = self.cursor_col as usize;
        let end = (start + count.max(1) as usize).min(self.cols as usize);
        if let Some(row) = self.grid.get_mut(r) {
            for cell in &mut row[start..end] {
                *cell = blank;
            }
        }
    }

    pub fn insert_chars(&mut self, count: u16) {
        let blank = self.blank_cell();
        let r = self.cursor_row as usize;
        let c = self.cursor_col as usize;
        if let Some(row) = self.grid.get_mut(r) {
            let n = (count.max(1) as usize).min(row.len().saturating_sub(c));
            for _ in 0..n {
                row.pop();
                row.insert(c, blank);
            }
        }
    }

    pub fn delete_chars(&mut self, count: u16) {
        let blank = self.blank_cell();
        let r = self.cursor_row as usize;
        let c = self.cursor_col as usize;
        if let Some(row) = self.grid.get_mut(r) {
            let n = (count.max(1) as usize).min(row.len().saturating_sub(c));
            for _ in 0..n {
                row.remove(c);
                row.push(blank);
            }
        }
    }

    pub fn insert_lines(&mut self, count: u16) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.cursor_row;
        self.scroll_down_region(count);
        self.scroll_top = saved_top;
    }

    pub fn delete_lines(&mut self, count: u16) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = self.cursor_row;
        let prev_alt = self.in_alt_screen;
        self.in_alt_screen = true;
        self.scroll_up_region(count);
        self.in_alt_screen = prev_alt;
        self.scroll_top = saved_top;
    }

    pub fn save_cursor(&mut self) {
        let snap = SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            style: self.style,
            pending_wrap: self.pending_wrap,
            origin_mode: self.origin_mode,
        };
        if self.in_alt_screen {
            self.saved_alt = snap;
        } else {
            self.saved_primary = snap;
        }
    }

    pub fn restore_cursor(&mut self) {
        let snap = if self.in_alt_screen {
            self.saved_alt
        } else {
            self.saved_primary
        };
        self.cursor_row = snap.row.min(self.rows - 1);
        self.cursor_col = snap.col.min(self.cols - 1);
        self.style = snap.style;
        self.pending_wrap = snap.pending_wrap;
        self.origin_mode = snap.origin_mode;
    }

    pub fn enter_alt_screen(&mut self, save_cursor_pos: bool) {
        if self.in_alt_screen {
            return;
        }
        if save_cursor_pos {
            self.alt_entry_cursor = Some((
                self.cursor_row,
                self.cursor_col,
                self.style,
                self.pending_wrap,
            ));
        }
        let old = std::mem::replace(
            &mut self.grid,
            vec![vec![Cell::default(); self.cols as usize]; self.rows as usize],
        );
        self.alt_grid = Some(old);
        self.in_alt_screen = true;
        self.scroll_view_offset = 0;
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
    }

    pub fn leave_alt_screen(&mut self, restore_cursor_pos: bool) {
        if !self.in_alt_screen {
            return;
        }
        if let Some(mut primary) = self.alt_grid.take() {
            primary.resize_with(self.rows as usize, || {
                vec![Cell::default(); self.cols as usize]
            });
            for row in &mut primary {
                row.resize(self.cols as usize, Cell::default());
            }
            self.grid = primary;
        }
        self.in_alt_screen = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        if restore_cursor_pos {
            if let Some((r, c, s, pw)) = self.alt_entry_cursor.take() {
                self.cursor_row = r.min(self.rows - 1);
                self.cursor_col = c.min(self.cols - 1);
                self.style = s;
                self.pending_wrap = pw;
            }
        }
    }

    pub fn full_reset(&mut self) {
        let rows = self.rows;
        let cols = self.cols;
        *self = Self::new(rows, cols);
    }

    pub fn visible_rows(&self) -> Vec<&[Cell]> {
        let r = self.rows as usize;
        if self.in_alt_screen || self.scroll_view_offset == 0 {
            return self.grid.iter().map(|row| row.as_slice()).collect();
        }
        let sb_len = self.scrollback.len();
        let offset = self.scroll_view_offset.min(sb_len);
        let start_in_sb = sb_len - offset;
        let mut out = Vec::with_capacity(r);
        for idx in start_in_sb..sb_len {
            if out.len() >= r {
                break;
            }
            if let Some(row) = self.scrollback.get(idx) {
                out.push(row.as_slice());
            }
        }
        for row in &self.grid {
            if out.len() >= r {
                break;
            }
            out.push(row.as_slice());
        }
        out
    }

    pub fn row_text(&self, row: usize) -> String {
        self.grid
            .get(row)
            .map(|r| {
                r.iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .unwrap_or_default()
    }

    pub fn all_text(&self) -> String {
        let mut lines: Vec<String> = (0..self.rows as usize).map(|r| self.row_text(r)).collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }
}
