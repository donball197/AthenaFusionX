use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl TermColor {
    pub fn to_ratatui(self) -> Color {
        match self {
            TermColor::Default => Color::Reset,
            TermColor::Indexed(0) => Color::Black,
            TermColor::Indexed(1) => Color::Red,
            TermColor::Indexed(2) => Color::Green,
            TermColor::Indexed(3) => Color::Yellow,
            TermColor::Indexed(4) => Color::Blue,
            TermColor::Indexed(5) => Color::Magenta,
            TermColor::Indexed(6) => Color::Cyan,
            TermColor::Indexed(7) => Color::Gray,
            TermColor::Indexed(8) => Color::DarkGray,
            TermColor::Indexed(9) => Color::LightRed,
            TermColor::Indexed(10) => Color::LightGreen,
            TermColor::Indexed(11) => Color::LightYellow,
            TermColor::Indexed(12) => Color::LightBlue,
            TermColor::Indexed(13) => Color::LightMagenta,
            TermColor::Indexed(14) => Color::LightCyan,
            TermColor::Indexed(15) => Color::White,
            TermColor::Indexed(idx) => {
                let (r, g, b) = xterm_256_to_rgb(idx);
                Color::Rgb(r, g, b)
            }
            TermColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
        }
    }
}

pub fn xterm_256_to_rgb(idx: u8) -> (u8, u8, u8) {
    match idx {
        0 => (0, 0, 0),
        1 => (205, 49, 49),
        2 => (13, 188, 121),
        3 => (229, 229, 16),
        4 => (36, 114, 200),
        5 => (188, 63, 188),
        6 => (17, 168, 205),
        7 => (229, 229, 229),
        8 => (102, 102, 102),
        9 => (241, 76, 76),
        10 => (35, 209, 139),
        11 => (245, 245, 67),
        12 => (59, 142, 234),
        13 => (214, 112, 214),
        14 => (41, 184, 219),
        15 => (255, 255, 255),
        16..=231 => {
            let n = idx - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let conv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (conv(r), conv(g), conv(b))
        }
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            (v, v, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_xterm_cube_and_grayscale() {
        assert_eq!(xterm_256_to_rgb(16), (0, 0, 0));
        assert_eq!(xterm_256_to_rgb(196), (255, 0, 0));
        assert_eq!(xterm_256_to_rgb(231), (255, 255, 255));
        assert_eq!(xterm_256_to_rgb(232), (8, 8, 8));
        assert_eq!(xterm_256_to_rgb(255), (238, 238, 238));
        assert_eq!(TermColor::Default.to_ratatui(), Color::Reset);
        assert_eq!(TermColor::Indexed(196).to_ratatui(), Color::Rgb(255, 0, 0));
    }
}
