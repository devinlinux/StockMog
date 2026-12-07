//  imports
use ratatui::style::{Color, Modifier, Style};

pub const BACKGROUND: Color = Color::Rgb(8, 9, 11);
pub const TEXT: Color = Color::Rgb(232, 234, 237);
pub const DIM: Color = Color::Rgb(122, 128, 136);

pub const FAINT: Color = Color::Rgb(52, 56, 62);
pub const ACCENT: Color = Color::Rgb(72, 168, 255);
pub const GO: Color = Color::Rgb(64, 204, 128);
pub const CAUTION: Color = Color::Rgb(240, 180, 48);
pub const FAULT: Color = Color::Rgb(240, 84, 84);

pub fn fg(color: Color) -> Style {
    Style::default().fg(color).bg(BACKGROUND)
}

pub fn bold(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}

//  green is gain, red is loss, white is neutral
pub fn sign(value: f64) -> Color {
    match value {
        v if v > 0.0 => GO,
        v if v < 0.0 => FAULT,
        _ => TEXT,
    }
}

//  a color between from and to
pub fn blend(from: Color, to: Color, t: f32) -> Color {
    let (Color::Rgb(r0, g0, b0), Color::Rgb(r1, g1, b1)) = (from, to) else { return to };
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1))
}
