//  imports
use chrono::{ DateTime, Timelike };
use chrono_tz::{ America::New_York, Tz };
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };
use ratatui::style::{ Color, Style };

use crate::state::Ns;
use super::theme::{ self, fg };

pub fn text(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, s: &str, style: Style) {
    if dx < area.width && dy < area.height {
        buf.set_stringn(area.x + dx, area.y + dy, s, (area.width - dx) as usize, style);
    }
}

pub fn section(buf: &mut Buffer, area: Rect, title: &str) -> Rect {
    text(buf, area, 0, 0, &"─".repeat(area.width as usize), fg(theme::FAINT));
    text(buf, area, 0, 0, &format!("{title} "), fg(theme::DIM));
    Rect { y: area.y + 2, height: area.height.saturating_sub(2), ..area }
}

//  telemetry readout
pub fn readout(buf: &mut Buffer, area: Rect, label: &str, value: &str, unit: &str, color: Color) {
    text(buf, area, 0, 0, label, fg(theme::DIM));
    text(buf, area, 0, 1, value, theme::bold(color));
    text(buf, area, value.chars().count() as u16 + 1, 1, unit, fg(theme::DIM));
}

//  split an area into equally sized columns with a spacing gap
pub fn columns<const N: usize>(area: Rect) -> [Rect; N] {
    Layout::horizontal([Constraint::Fill(1); N]).spacing(3).areas(area)
}

//  a fractionally filled horizontal line
pub fn bar(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, width: u16, fraction: f32, color: Color) {
    let filled = (fraction.clamp(0.0, 1.0) * width as f32).round() as usize;
    text(buf, area, dx, dy, &"━".repeat(width as usize), fg(theme::FAINT));
    text(buf, area, dx, dy, &"━".repeat(filled), fg(color));
}

//  a one row chart of values
pub fn sparkline(values: &[f32], width: usize) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let low = values.iter().copied().fold(f32::INFINITY, f32::min);
    let high = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let width = width.min(values.len());
    let level = |v: f32| ((v - low) / (high - low).max(1e-9) * 7.0).round() as usize;
    (0..width).map(|i| LEVELS[level(values[i * values.len() / width]).min(7)]).collect()
}

//  percentage change from base to now
pub fn change(now: f64, base: f64) -> f64 {
    if base > 0.0 && now > 0.0 {
        (now / base - 1.0) * 100.0
    } else {
        0.0
    }
}

//  dollars but nicely formatted with commas
pub fn money(x: f64) -> String {
    let digits = format!("{:.2}", x.abs());
    let (whole, cents) = digits.split_once('.').unwrap_or((&digits, "00"));
    let mut out = String::from(if x < 0.0 { "-" } else { "" });
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    format!("{out}.{cents}")
}

pub fn new_york(t: Ns) -> DateTime<Tz> {
    DateTime::from_timestamp_nanos(t).with_timezone(&New_York)
}

//  minutes since midnight in New York
pub fn minute_of_day(t: Ns) -> u32 {
    let time = new_york(t);
    time.hour() * 60 + time.minute()
}

pub fn clock(t: Ns) -> String {
    match t {
        t if t > 0 => new_york(t).format("%H:%M:%S").to_string(),
        _ => "--:--:--".into(),
    }
}

pub fn hms(seconds: i64) -> String {
    let s = seconds.max(0);
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
