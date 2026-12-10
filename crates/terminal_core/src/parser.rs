use crate::color::TermColor;
use crate::screen::{CellStyle, ScreenBuffer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    OscString,
    OscEsc,
    DcsString,
    DcsEsc,
}

pub struct TerminalParser {
    state: State,
    private_prefix: Option<u8>,
    csi_buf: Vec<u8>,
    osc_buf: Vec<u8>,
    utf8_buf: [u8; 4],
    utf8_len: usize,
    utf8_expected: usize,
}

impl Default for TerminalParser {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalParser {
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            private_prefix: None,
            csi_buf: Vec::with_capacity(64),
            osc_buf: Vec::with_capacity(128),
            utf8_buf: [0; 4],
            utf8_len: 0,
            utf8_expected: 0,
        }
    }

    pub fn feed(&mut self, screen: &mut ScreenBuffer, bytes: &[u8]) {
        for &b in bytes {
            self.step(screen, b);
        }
    }

    fn flush_bad_utf8(&mut self, screen: &mut ScreenBuffer) {
        if self.utf8_len > 0 {
            self.utf8_len = 0;
            self.utf8_expected = 0;
            screen.put_char('\u{FFFD}');
        }
    }

    fn step(&mut self, screen: &mut ScreenBuffer, b: u8) {
        match self.state {
            State::OscString => {
                if b == 0x07 {
                    self.finish_osc(screen);
                    self.state = State::Ground;
                } else if b == 0x1B {
                    self.state = State::OscEsc;
                } else if self.osc_buf.len() < 512 {
                    self.osc_buf.push(b);
                }
                return;
            }
            State::OscEsc => {
                if b == b'\\' {
                    self.finish_osc(screen);
                    self.state = State::Ground;
                } else {
                    self.osc_buf.clear();
                    self.state = State::Escape;
                    self.step(screen, b);
                }
                return;
            }
            State::DcsString => {
                if b == 0x1B {
                    self.state = State::DcsEsc;
                }
                return;
            }
            State::DcsEsc => {
                if b == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::DcsString;
                }
                return;
            }
            _ => {}
        }

        if b == 0x1B {
            self.flush_bad_utf8(screen);
            self.state = State::Escape;
            self.private_prefix = None;
            self.csi_buf.clear();
            return;
        }

        match self.state {
            State::Ground => self.handle_ground(screen, b),
            State::Escape => self.handle_escape(screen, b),
            State::EscapeIntermediate => {
                if (0x30..=0x7E).contains(&b) {
                    self.state = State::Ground;
                }
            }
            State::CsiEntry => self.handle_csi(screen, b),
            State::OscString | State::OscEsc | State::DcsString | State::DcsEsc => {}
        }
    }

    fn handle_ground(&mut self, screen: &mut ScreenBuffer, b: u8) {
        if b < 0x80 {
            self.flush_bad_utf8(screen);
            match b {
                0x00 => {}
                0x07 => {}
                0x08 => screen.backspace(),
                0x09 => screen.tab(),
                0x0A | 0x0B | 0x0C => screen.line_feed(),
                0x0D => screen.carriage_return(),
                0x20..=0x7E => screen.put_char(b as char),
                _ => {}
            }
            return;
        }

        if self.utf8_expected == 0 {
            let expected = if (0xC2..=0xDF).contains(&b) {
                2
            } else if (0xE0..=0xEF).contains(&b) {
                3
            } else if (0xF0..=0xF4).contains(&b) {
                4
            } else {
                screen.put_char('\u{FFFD}');
                return;
            };
            self.utf8_buf[0] = b;
            self.utf8_len = 1;
            self.utf8_expected = expected;
        } else if (0x80..=0xBF).contains(&b) {
            self.utf8_buf[self.utf8_len] = b;
            self.utf8_len += 1;
            if self.utf8_len == self.utf8_expected {
                let s = std::str::from_utf8(&self.utf8_buf[..self.utf8_len]);
                self.utf8_len = 0;
                self.utf8_expected = 0;
                if let Ok(text) = s {
                    for ch in text.chars() {
                        screen.put_char(ch);
                    }
                } else {
                    screen.put_char('\u{FFFD}');
                }
            }
        } else {
            self.flush_bad_utf8(screen);
            self.handle_ground(screen, b);
        }
    }

    fn handle_escape(&mut self, screen: &mut ScreenBuffer, b: u8) {
        match b {
            b'[' => {
                self.csi_buf.clear();
                self.private_prefix = None;
                self.state = State::CsiEntry;
            }
            b']' => {
                self.osc_buf.clear();
                self.state = State::OscString;
            }
            b'P' => {
                self.state = State::DcsString;
            }
            b'7' => {
                screen.save_cursor();
                self.state = State::Ground;
            }
            b'8' => {
                screen.restore_cursor();
                self.state = State::Ground;
            }
            b'D' => {
                screen.line_feed();
                self.state = State::Ground;
            }
            b'E' => {
                screen.carriage_return();
                screen.line_feed();
                self.state = State::Ground;
            }
            b'M' => {
                screen.reverse_index();
                self.state = State::Ground;
            }
            b'c' => {
                screen.full_reset();
                self.state = State::Ground;
            }
            b'(' | b')' | b'*' | b'+' | b'#' | b' ' => {
                self.state = State::EscapeIntermediate;
            }
            _ => {
                self.state = State::Ground;
            }
        }
    }

    fn handle_csi(&mut self, screen: &mut ScreenBuffer, b: u8) {
        match b {
            0x08 => screen.backspace(),
            0x09 => screen.tab(),
            0x0A | 0x0B | 0x0C => screen.line_feed(),
            0x0D => screen.carriage_return(),
            b'?' | b'>' | b'<' | b'=' if self.csi_buf.is_empty() && self.private_prefix.is_none() => {
                self.private_prefix = Some(b);
            }
            b'0'..=b'9' | b';' | b':' | 0x20..=0x2F => {
                if self.csi_buf.len() < 256 {
                    self.csi_buf.push(b);
                }
            }
            0x40..=0x7E => {
                self.dispatch_csi(screen, b);
                self.csi_buf.clear();
                self.private_prefix = None;
                self.state = State::Ground;
            }
            _ => {
                self.csi_buf.clear();
                self.private_prefix = None;
                self.state = State::Ground;
            }
        }
    }

    fn finish_osc(&mut self, screen: &mut ScreenBuffer) {
        let text = String::from_utf8_lossy(&self.osc_buf);
        if let Some((code, val)) = text.split_once(';') {
            if code == "0" || code == "2" {
                let clean = val.trim();
                if !clean.is_empty() {
                    screen.title = clean.to_string();
                }
            }
        }
        self.osc_buf.clear();
    }

    fn parse_params(&self) -> Vec<u16> {
        let clean: String = self
            .csi_buf
            .iter()
            .copied()
            .filter(|&c| c.is_ascii_digit() || c == b';' || c == b':')
            .map(|c| if c == b':' { ';' } else { c as char })
            .collect();
        if clean.is_empty() {
            return Vec::new();
        }
        clean
            .split(';')
            .map(|part| part.parse::<u16>().unwrap_or(0))
            .collect()
    }

    fn param_or(params: &[u16], idx: usize, default: u16) -> u16 {
        match params.get(idx).copied() {
            Some(0) | None => default,
            Some(v) => v,
        }
    }

    fn dispatch_csi(&self, screen: &mut ScreenBuffer, final_byte: u8) {
        let params = self.parse_params();
        if self.private_prefix == Some(b'?') {
            let set = final_byte == b'h';
            if final_byte == b'h' || final_byte == b'l' {
                for &p in &params {
                    match p {
                        1 => screen.app_cursor_keys = set,
                        6 => {
                            screen.origin_mode = set;
                            screen.move_cursor_to(1, 1);
                        }
                        7 => screen.auto_wrap = set,
                        25 => screen.cursor_visible = set,
                        47 | 1047 => {
                            if set {
                                screen.enter_alt_screen(false);
                            } else {
                                screen.leave_alt_screen(false);
                            }
                        }
                        1049 => {
                            if set {
                                screen.enter_alt_screen(true);
                            } else {
                                screen.leave_alt_screen(true);
                            }
                        }
                        1000 | 1002 | 1003 => screen.mouse_reporting = set,
                        1006 => screen.mouse_sgr = set,
                        2004 => screen.bracketed_paste = set,
                        _ => {}
                    }
                }
            }
            return;
        }

        if self.private_prefix.is_some() {
            if final_byte == b'c' && self.private_prefix == Some(b'>') {
                screen.outgoing_replies.push(b"\x1b[>0;10;0c".to_vec());
            }
            return;
        }

        match final_byte {
            b'A' => screen.move_cursor_rel(-(Self::param_or(&params, 0, 1) as i32), 0),
            b'B' | b'e' => screen.move_cursor_rel(Self::param_or(&params, 0, 1) as i32, 0),
            b'C' | b'a' => screen.move_cursor_rel(0, Self::param_or(&params, 0, 1) as i32),
            b'D' => screen.move_cursor_rel(0, -(Self::param_or(&params, 0, 1) as i32)),
            b'E' => {
                screen.move_cursor_rel(Self::param_or(&params, 0, 1) as i32, 0);
                screen.carriage_return();
            }
            b'F' => {
                screen.move_cursor_rel(-(Self::param_or(&params, 0, 1) as i32), 0);
                screen.carriage_return();
            }
            b'G' | b'`' => {
                let (r, _) = screen.cursor();
                let col = Self::param_or(&params, 0, 1);
                let row_1 = if screen.origin_mode {
                    r + 1
                } else {
                    r + 1
                };
                screen.move_cursor_to(row_1, col);
            }
            b'd' => {
                let (_, c) = screen.cursor();
                let row = Self::param_or(&params, 0, 1);
                screen.move_cursor_to(row, c + 1);
            }
            b'H' | b'f' => {
                let r = Self::param_or(&params, 0, 1);
                let c = Self::param_or(&params, 1, 1);
                screen.move_cursor_to(r, c);
            }
            b'J' => {
                let mode = params.first().copied().unwrap_or(0);
                screen.erase_display(mode);
            }
            b'K' => {
                let mode = params.first().copied().unwrap_or(0);
                screen.erase_line(mode);
            }
            b'L' => screen.insert_lines(Self::param_or(&params, 0, 1)),
            b'M' => screen.delete_lines(Self::param_or(&params, 0, 1)),
            b'@' => screen.insert_chars(Self::param_or(&params, 0, 1)),
            b'P' => screen.delete_chars(Self::param_or(&params, 0, 1)),
            b'X' => screen.erase_chars(Self::param_or(&params, 0, 1)),
            b'S' => screen.scroll_up_region(Self::param_or(&params, 0, 1)),
            b'T' => screen.scroll_down_region(Self::param_or(&params, 0, 1)),
            b'r' => {
                let top = Self::param_or(&params, 0, 1);
                let bottom = params.get(1).copied().unwrap_or(0);
                screen.set_scroll_region(top, bottom);
            }
            b's' => screen.save_cursor(),
            b'u' => screen.restore_cursor(),
            b'm' => apply_sgr(&mut screen.style, &params),
            b'n' => match params.first().copied().unwrap_or(0) {
                5 => screen.outgoing_replies.push(b"\x1b[0n".to_vec()),
                6 => {
                    let (r, c) = screen.cursor();
                    screen
                        .outgoing_replies
                        .push(format!("\x1b[{};{}R", r + 1, c + 1).into_bytes());
                }
                _ => {}
            },
            b'c' => {
                screen.outgoing_replies.push(b"\x1b[?62;c".to_vec());
            }
            _ => {}
        }
    }
}

fn apply_sgr(style: &mut CellStyle, params: &[u16]) {
    if params.is_empty() {
        *style = CellStyle::default();
        return;
    }
    let mut i = 0;
    while i < params.len() {
        match params[i] {
            0 => *style = CellStyle::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            7 => style.inverse = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            27 => style.inverse = false,
            30..=37 => style.fg = TermColor::Indexed((params[i] - 30) as u8),
            38 => {
                if let Some((color, consumed)) = parse_extended_color(&params[i + 1..]) {
                    style.fg = color;
                    i += consumed;
                }
            }
            39 => style.fg = TermColor::Default,
            40..=47 => style.bg = TermColor::Indexed((params[i] - 40) as u8),
            48 => {
                if let Some((color, consumed)) = parse_extended_color(&params[i + 1..]) {
                    style.bg = color;
                    i += consumed;
                }
            }
            49 => style.bg = TermColor::Default,
            90..=97 => style.fg = TermColor::Indexed((params[i] - 90 + 8) as u8),
            100..=107 => style.bg = TermColor::Indexed((params[i] - 100 + 8) as u8),
            _ => {}
        }
        i += 1;
    }
}

fn parse_extended_color(rest: &[u16]) -> Option<(TermColor, usize)> {
    match rest.first().copied() {
        Some(5) => rest
            .get(1)
            .map(|&idx| (TermColor::Indexed(idx.min(255) as u8), 2)),
        Some(2) if rest.len() >= 4 => {
            let r = rest[1].min(255) as u8;
            let g = rest[2].min(255) as u8;
            let b = rest[3].min(255) as u8;
            Some((TermColor::Rgb(r, g, b), 4))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_utf8_and_osc_title() {
        let mut screen = ScreenBuffer::new(10, 30);
        let mut parser = TerminalParser::new();
        let data = b"\x1b]0;Athena Shell\x07\xe2\x9c\x93 OK\r\n";
        parser.feed(&mut screen, &data[..8]);
        parser.feed(&mut screen, &data[8..18]);
        parser.feed(&mut screen, &data[18..]);
        assert_eq!(screen.title, "Athena Shell");
        assert_eq!(screen.row_text(0), "✓ OK");
    }

    #[test]
    fn alt_screen_preserves_primary_and_cursor() {
        let mut screen = ScreenBuffer::new(5, 20);
        let mut parser = TerminalParser::new();
        parser.feed(&mut screen, b"primary line\x1b[?1049halt view\x1b[?1049l");
        assert!(!screen.in_alt_screen);
        assert_eq!(screen.row_text(0), "primary line");
        assert_eq!(screen.cursor(), (0, 12));
    }

    #[test]
    fn scroll_region_and_sgr_truecolor() {
        let mut screen = ScreenBuffer::new(5, 20);
        let mut parser = TerminalParser::new();
        parser.feed(
            &mut screen,
            b"\x1b[38;2;10;20;30mA\x1b[0m\x1b[2;4r\x1b[4;1HL2\r\nL3\r\nL4",
        );
        let top_cell = screen.visible_rows()[0][0];
        assert_eq!(top_cell.ch, 'A');
        assert_eq!(top_cell.style.fg, TermColor::Rgb(10, 20, 30));
        assert_eq!(screen.row_text(1), "L2");
        assert_eq!(screen.row_text(2), "L3");
        assert_eq!(screen.row_text(3), "L4");
    }

    #[test]
    fn answers_dsr_cursor_query() {
        let mut screen = ScreenBuffer::new(10, 20);
        let mut parser = TerminalParser::new();
        parser.feed(&mut screen, b"\x1b[4;7H\x1b[6n");
        assert_eq!(screen.outgoing_replies, vec![b"\x1b[4;7R".to_vec()]);
    }
}
