use super::draw::{BG_DARK, CYAN};
use crate::screen::{CellStyle, ScreenBuffer};
use ratatui::text::{Line, Span};

pub(super) fn directive_cursor_pos(input: &str, byte_idx: usize, width: usize) -> (usize, usize) {
    let avail = width.saturating_sub(2).max(1);
    let clamped = byte_idx.min(input.len());
    let char_idx = input[..clamped].chars().count();
    (char_idx / avail, 2 + (char_idx % avail))
}

pub(super) fn directive_byte_at(
    input: &str,
    width: usize,
    scroll: usize,
    rel_row: usize,
    rel_col: usize,
) -> usize {
    let avail = width.saturating_sub(2).max(1);
    let abs_row = scroll.saturating_add(rel_row);
    let text_col = rel_col.saturating_sub(2).min(avail);
    let target_char = abs_row.saturating_mul(avail).saturating_add(text_col);
    input.char_indices().nth(target_char).map(|(b, _)| b).unwrap_or(input.len())
}

pub(super) fn word_bounds_at(input: &str, byte_idx: usize) -> (usize, usize) {
    if input.is_empty() {
        return (0, 0);
    }
    let idx = if byte_idx >= input.len() {
        prev_char_boundary(input, input.len())
    } else {
        let mut i = byte_idx;
        while i > 0 && !input.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.');
    let mut lo = idx;
    while lo > 0 {
        let p = prev_char_boundary(input, lo);
        if let Some(ch) = input[p..lo].chars().next() {
            if is_word(ch) {
                lo = p;
                continue;
            }
        }
        break;
    }
    let mut hi = next_char_boundary(input, idx);
    while hi < input.len() {
        let n = next_char_boundary(input, hi);
        if let Some(ch) = input[hi..n].chars().next() {
            if is_word(ch) {
                hi = n;
                continue;
            }
        }
        break;
    }
    (lo, hi)
}

pub(super) fn normalize_term_sel(a: (u16, u16), b: (u16, u16)) -> ((u16, u16), (u16, u16)) {
    if (a.1, a.0) <= (b.1, b.0) {
        (a, b)
    } else {
        (b, a)
    }
}

pub(super) fn cell_in_term_sel(col: u16, row: u16, sel: Option<((u16, u16), (u16, u16))>) -> bool {
    let Some((a, b)) = sel else { return false };
    if a == b {
        return false;
    }
    let ((sc, sr), (ec, er)) = normalize_term_sel(a, b);
    if row < sr || row > er {
        false
    } else if sr == er {
        col >= sc && col <= ec
    } else if row == sr {
        col >= sc
    } else if row == er {
        col <= ec
    } else {
        true
    }
}

pub(super) fn extract_screen_selection(screen: &ScreenBuffer, a: (u16, u16), b: (u16, u16)) -> String {
    let ((sc, sr), (ec, er)) = normalize_term_sel(a, b);
    let visible = screen.visible_rows();
    let mut out: Vec<String> = Vec::new();
    for (r_idx, row) in visible.into_iter().enumerate() {
        let r = r_idx as u16;
        if r < sr || r > er {
            continue;
        }
        let col_start = if r == sr { sc as usize } else { 0 };
        let col_end = if r == er { (ec as usize) + 1 } else { row.len() };
        let s: String = row
            .iter()
            .enumerate()
            .filter(|(c, _)| *c >= col_start && *c < col_end)
            .map(|(_, cell)| cell.ch)
            .collect();
        out.push(s.trim_end().to_string());
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

pub(super) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    out
}

pub(super) fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 {
        i -= 1;
        if s.is_char_boundary(i) {
            return i;
        }
    }
    0
}

pub(super) fn next_char_boundary(s: &str, idx: usize) -> usize {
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

pub(super) fn render_screen_lines(
    screen: &ScreenBuffer,
    term_sel: Option<((u16, u16), (u16, u16))>,
) -> Vec<Line<'static>> {
    let visible = screen.visible_rows();
    let mut lines = Vec::with_capacity(visible.len());
    for (r_idx, row) in visible.into_iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cur_key: Option<(CellStyle, bool)> = None;
        let mut run = String::new();
        for (c_idx, cell) in row.iter().enumerate() {
            let selected = cell_in_term_sel(c_idx as u16, r_idx as u16, term_sel);
            let key = (cell.style, selected);
            if cur_key == Some(key) {
                run.push(cell.ch);
            } else {
                if !run.is_empty() {
                    if let Some((st, sel)) = cur_key {
                        let rstyle = if sel {
                            st.to_ratatui().bg(CYAN).fg(BG_DARK)
                        } else {
                            st.to_ratatui()
                        };
                        spans.push(Span::styled(std::mem::take(&mut run), rstyle));
                    }
                }
                cur_key = Some(key);
                run.push(cell.ch);
            }
        }
        if !run.is_empty() {
            if let Some((st, sel)) = cur_key {
                let rstyle =
                    if sel { st.to_ratatui().bg(CYAN).fg(BG_DARK) } else { st.to_ratatui() };
                spans.push(Span::styled(run, rstyle));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directive_click_and_wrap_mapping_maps_chars_and_continuation_lines() {
        let text = "abcdefghij12345";
        let width = 10; // avail = 8 chars per row after 2-char prefix
        assert_eq!(directive_cursor_pos(text, 0, width), (0, 2));
        assert_eq!(directive_cursor_pos(text, 8, width), (1, 2));
        assert_eq!(directive_cursor_pos(text, 10, width), (1, 4));
        assert_eq!(directive_byte_at(text, width, 0, 0, 2), 0);
        assert_eq!(directive_byte_at(text, width, 0, 0, 5), 3);
        assert_eq!(directive_byte_at(text, width, 0, 1, 2), 8);
        assert_eq!(directive_byte_at(text, width, 0, 1, 4), 10);
        assert_eq!(directive_byte_at(text, width, 0, 3, 9), text.len());
    }

    #[test]
    fn directive_word_bounds_selects_identifier_under_click() {
        let s = "audit crates/terminal_core/src/tui.rs carefully";
        let pos = s.find("tui").unwrap() + 1;
        let (lo, hi) = word_bounds_at(s, pos);
        assert_eq!(&s[lo..hi], "crates/terminal_core/src/tui.rs");
    }

    #[test]
    fn term_selection_ordering_handles_reverse_drag() {
        assert!(cell_in_term_sel(5, 1, Some(((8, 2), (2, 1)))));
        assert!(!cell_in_term_sel(1, 1, Some(((8, 2), (2, 1)))));
        assert!(cell_in_term_sel(0, 2, Some(((8, 2), (2, 1)))));
        assert!(!cell_in_term_sel(9, 2, Some(((8, 2), (2, 1)))));
    }
}
