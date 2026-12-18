//! Default terminal colors (a dark theme) and resolution of ANSI colors to RGB.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

pub const FOREGROUND: Rgb = rgb(0xd4d4d4);
pub const BACKGROUND: Rgb = rgb(0x1e1e1e);

const ANSI: [Rgb; 16] = [
    rgb(0x1e1e1e),
    rgb(0xf14c4c),
    rgb(0x23d18b),
    rgb(0xf5f543),
    rgb(0x3b8eea),
    rgb(0xd670d6),
    rgb(0x29b8db),
    rgb(0xcccccc),
    rgb(0x666666),
    rgb(0xf14c4c),
    rgb(0x23d18b),
    rgb(0xf5f543),
    rgb(0x3b8eea),
    rgb(0xd670d6),
    rgb(0x29b8db),
    rgb(0xe5e5e5),
];

fn indexed(i: u8) -> Rgb {
    match i {
        0..=15 => ANSI[i as usize],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb {
                r: level(i / 36),
                g: level((i / 6) % 6),
                b: level(i % 6),
            }
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Rgb { r: v, g: v, b: v }
        }
    }
}

fn from_term(c: alacritty_terminal::vte::ansi::Rgb) -> Rgb {
    Rgb {
        r: c.r,
        g: c.g,
        b: c.b,
    }
}

pub(crate) fn resolve(color: Color, overrides: &Colors, is_fg: bool) -> Rgb {
    match color {
        Color::Spec(c) => from_term(c),
        Color::Indexed(i) => overrides[i as usize]
            .map(from_term)
            .unwrap_or_else(|| indexed(i)),
        Color::Named(n) => {
            if let Some(c) = overrides[n as usize] {
                return from_term(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => FOREGROUND,
                NamedColor::Background => BACKGROUND,
                NamedColor::DimForeground => rgb(0x9a9a9a),
                NamedColor::Cursor => FOREGROUND,
                other => {
                    let idx = other as usize;
                    if idx < 16 {
                        ANSI[idx]
                    } else if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                        .contains(&idx)
                    {
                        let base = ANSI[idx - NamedColor::DimBlack as usize];
                        Rgb {
                            r: base.r / 3 * 2,
                            g: base.g / 3 * 2,
                            b: base.b / 3 * 2,
                        }
                    } else if is_fg {
                        FOREGROUND
                    } else {
                        BACKGROUND
                    }
                }
            }
        }
    }
}

pub(crate) fn resolve_named_bg(overrides: &Colors) -> Rgb {
    overrides[NamedColor::Background as usize]
        .map(from_term)
        .unwrap_or(BACKGROUND)
}
