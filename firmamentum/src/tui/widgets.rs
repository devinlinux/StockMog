//  imports
use chrono::{ DateTime, Timelike };
use chrono_tz::{ America::New_York, Tz };
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };
use ratatui::style::{ Color, Style };
use ratatui::symbols::Marker;
use ratatui::text::Span;
use ratatui::widgets::{
    Axis,
    Chart,
    Dataset,
    GraphType,
    Widget,
};

use crate::state::Ns;
use super::theme::{ self, fg };

pub const CLOCK: &str = "%H:%M:%S";
pub const STAMP: &str = "%d %b %H:%M";

pub fn text(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, s: &str, style: Style) {
    if dx < area.width && dy < area.height {
        buf.set_stringn(area.x + dx, area.y + dy, s, (area.width - dx) as usize, style);
    }
}

pub fn section(buf: &mut Buffer, area: Rect, title: &str) -> Rect {
    text(buf, area, 0, 0, &"─".repeat(area.width as usize), fg(theme::FAINT));
    text(buf, area, 0, 0, &format!("{title} "), fg(theme::DIM));
    below(area, 2)
}

pub fn below(area: Rect, rows: u16) -> Rect {
    Rect { y: area.y + rows.min(area.height), height: area.height.saturating_sub(rows), ..area }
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

pub fn heat(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, width: u16, values: &[f32]) {
    if values.is_empty() {
        return;
    }
    let peak = values.iter().fold(1e-9_f32, |peak, v| peak.max(v.abs()));
    for i in 0..width {
        let value = values[i as usize * values.len() / width as usize];
        let tone = if value >= 0.0 { theme::ACCENT } else { theme::TEXT };
        text(buf, area, dx + i, dy, "█", fg(theme::blend(theme::BACKGROUND, tone, value.abs() / peak)));
    }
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

pub fn chart(buf: &mut Buffer, area: Rect, series: &[(&[(f64, f64)], Color)], ends: [String; 2]) {
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (x, y) in series.iter().flat_map(|(points, _)| points.iter()) {
        (x0, x1, y0, y1) = (x0.min(*x), x1.max(*x), y0.min(*y), y1.max(*y));
    }
    if x0 > x1 {
        return text(buf, area, 0, 0, "NO DATA YET", fg(theme::FAINT));
    }

    let pad = ((y1 - y0) * 0.1).max(y1.abs() * 1e-4).max(1e-9);
    let dim = |label: String| Span::styled(label, fg(theme::DIM));
    let line = |points, color| {
        Dataset::default().marker(Marker::Braille).graph_type(GraphType::Line).style(fg(color)).data(points)
    };
    let lines = series.iter().map(|(points, color)| line(points, *color)).collect();
    let x_axis = Axis::default().style(fg(theme::FAINT)).bounds([x0, x1.max(x0 + 1.0)]).labels(ends.map(dim));
    let y_labels = [dim(money(y0 - pad)), dim(money(y1 + pad))];
    let y_axis = Axis::default().style(fg(theme::FAINT)).bounds([y0 - pad, y1 + pad]).labels(y_labels);
    Chart::new(lines).x_axis(x_axis).y_axis(y_axis).render(area, buf);
}

//  today's one minute prices as a chart
pub fn price_chart(buf: &mut Buffer, area: Rect, closes: &[f32], reference: f64) {
    let price: Vec<(f64, f64)> = closes.iter().enumerate().map(|(i, c)| (i as f64, *c as f64)).collect();
    let end = price.len().max(2) as f64 - 1.0;

    let level = if reference > 0.0 { vec![(0.0, reference), (end, reference)] } else { Vec::new() };
    let ends = ["OPEN".to_string(), "NOW".to_string()];
    chart(buf, area, &[(&level, theme::DIM), (&price, theme::ACCENT)], ends);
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

//  a large number in short form
pub fn compact(x: f64) -> String {
    match x {
        x if x >= 1e9 => format!("{:.1}B", x / 1e9),
        x if x >= 1e6 => format!("{:.1}M", x / 1e6),
        x if x >= 1e3 => format!("{:.0}K", x / 1e3),
        x => format!("{x:.0}"),
    }
}

pub fn new_york(t: Ns) -> DateTime<Tz> {
    DateTime::from_timestamp_nanos(t).with_timezone(&New_York)
}

//  minutes since midnight in New York
pub fn minute_of_day(t: Ns) -> u32 {
    let time = new_york(t);
    time.hour() * 60 + time.minute()
}

//  a new york time in either CLOCK or STAMP format
pub fn time(t: Ns, format: &str) -> String {
    match t {
        t if t > 0 => new_york(t).format(format).to_string(),
        _ => "--:--:--".into(),
    }
}

pub fn hms(seconds: i64) -> String {
    let s = seconds.max(0);
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
