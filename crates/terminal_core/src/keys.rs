use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

pub fn encode_key(key: KeyEvent, app_cursor_keys: bool) -> Option<Vec<u8>> {
    if matches!(key.kind, KeyEventKind::Release) {
        return None;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if let KeyCode::Char(c) = key.code {
        if ctrl {
            let byte = match c {
                ' ' | '@' | '2' => Some(0x00),
                'a'..='z' => Some((c as u8) - b'a' + 1),
                'A'..='Z' => Some((c as u8) - b'A' + 1),
                '[' | '3' => Some(0x1B),
                '\\' | '4' => Some(0x1C),
                ']' | '5' => Some(0x1D),
                '^' | '6' => Some(0x1E),
                '_' | '7' | '/' => Some(0x1F),
                '8' => Some(0x7F),
                _ => None,
            }?;
            return Some(if alt { vec![0x1B, byte] } else { vec![byte] });
        }
        let mut buf = [0u8; 4];
        let s = c.encode_utf8(&mut buf);
        let mut out = Vec::with_capacity(s.len() + 1);
        if alt {
            out.push(0x1B);
        }
        out.extend_from_slice(s.as_bytes());
        return Some(out);
    }

    let seq: Vec<u8> = match key.code {
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => {
            if alt {
                vec![0x1B, 0x7F]
            } else {
                vec![0x7F]
            }
        }
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1B],
        KeyCode::Up => {
            if app_cursor_keys {
                b"\x1bOA".to_vec()
            } else {
                b"\x1b[A".to_vec()
            }
        }
        KeyCode::Down => {
            if app_cursor_keys {
                b"\x1bOB".to_vec()
            } else {
                b"\x1b[B".to_vec()
            }
        }
        KeyCode::Right => {
            if app_cursor_keys {
                b"\x1bOC".to_vec()
            } else {
                b"\x1b[C".to_vec()
            }
        }
        KeyCode::Left => {
            if app_cursor_keys {
                b"\x1bOD".to_vec()
            } else {
                b"\x1b[D".to_vec()
            }
        }
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::F(1) => b"\x1bOP".to_vec(),
        KeyCode::F(2) => b"\x1bOQ".to_vec(),
        KeyCode::F(3) => b"\x1bOR".to_vec(),
        KeyCode::F(4) => b"\x1bOS".to_vec(),
        KeyCode::F(5) => b"\x1b[15~".to_vec(),
        KeyCode::F(6) => b"\x1b[17~".to_vec(),
        KeyCode::F(7) => b"\x1b[18~".to_vec(),
        KeyCode::F(8) => b"\x1b[19~".to_vec(),
        KeyCode::F(9) => b"\x1b[20~".to_vec(),
        KeyCode::F(10) => b"\x1b[21~".to_vec(),
        KeyCode::F(11) => b"\x1b[23~".to_vec(),
        KeyCode::F(12) => b"\x1b[24~".to_vec(),
        _ => return None,
    };

    Some(seq)
}

pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let mut out = Vec::with_capacity(normalized.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(normalized.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ctrl_arrows_and_paste() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(encode_key(ctrl_c, false), Some(vec![0x03]));

        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(encode_key(up, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key(up, true), Some(b"\x1bOA".to_vec()));

        assert_eq!(
            encode_paste("echo hi\n", true),
            b"\x1b[200~echo hi\r\x1b[201~".to_vec()
        );
    }
}
