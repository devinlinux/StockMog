//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };
use ratatui::style::Color;
use ratatui::text::{ Line, Span };
use ratatui::widgets::{ Paragraph, Widget, Wrap };

use super::theme::{ self, bold, fg };
use super::widgets::{
    self,
    bar,
    columns,
    compact,
    heat,
    readout,
    section,
    text,
};
use super::App;
use crate::state::{Mode, State};

//  statuses during which the model is busy - this is when we will use the breathing animation
const WORKING: [&str; 3] = [ "loading history and news", "thinking", "placing the trade" ];

pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let model = &st.model;
    if !model.connected {
        return status(buf, area, st, app);
    }
    let (doing, color) = activity(st, app);
    let pick = model.ranking.iter().find(|ranked| ranked.action != "wait");
    let steps = model.layers.len() as u16 + 3;
    let [top, rest] = Layout::vertical([Constraint::Length(4), Constraint::Fill(1)]).areas(area);
    let thirds = [Constraint::Percentage(30), Constraint::Percentage(36), Constraint::Fill(1)];
    let [left, middle, right] = Layout::horizontal(thirds).spacing(5).areas(rest);
    let [reasoning_area, attention_area] =
        Layout::vertical([Constraint::Length(steps), Constraint::Fill(1)]).areas(middle);
    let [map, stream] = Layout::vertical([Constraint::Percentage(50), Constraint::Fill(1)]).areas(right);

    let [c1, c2, c3, c4, c5] = columns(top);
    readout(buf, c1, "STATUS", &doing, "", color);
    readout(buf, c2, "PICK", pick.map_or("NONE", |ranked| &ranked.sym), "", theme::ACCENT);
    readout(buf, c3, "INFERENCE", &format!("{:.1}", model.infer_ms), "ms", theme::TEXT);
    readout(buf, c4, "PARAMETERS", &compact(model.params as f64), "", theme::TEXT);
    readout(buf, c5, "DEVICE", &model.device.to_uppercase(), "", theme::TEXT);

    let left = section(buf, left, "RANKING");
    ranking(buf, left, st, usize::MAX);
    reasoning(buf, reasoning_area, st);
    attention(buf, attention_area, st);
    latent(buf, map, st);
    thoughts(buf, stream, st);
}

//  activations of the reasoning network
fn reasoning(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "REASONING");
    if st.model.layers.is_empty() {
        return text(buf, area, 0, 0, "NO REASONING YET", fg(theme::FAINT));
    }
    for (row, (name, values)) in st.model.layers.iter().enumerate() {
        text(buf, area, 0, row as u16, name, fg(theme::DIM));
        heat(buf, area, 14, row as u16, area.width.saturating_sub(14), values);
    }
}

//  where the reasoning network looks
fn attention(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "ATTENTION");
    let model = &st.model;
    let inputs = model.attention_cols.len().max(1) as u16;
    let cell = (area.width.saturating_sub(8) / inputs).clamp(1, 10);
    for (i, name) in model.attention_cols.iter().enumerate() {
        let label: String = name.chars().take(cell as usize - 1).collect();
        text(buf, area, 8 + i as u16 * cell, 0, &label, fg(theme::DIM));
    }
    for (row, (name, weights)) in model.attention_rows.iter().zip(&model.attention).enumerate() {
        text(buf, area, 0, row as u16 + 1, name, fg(theme::DIM));
        heat(buf, area, 8, row as u16 + 1, inputs * cell, weights);
    }
}

//  the stocks where the reasoning network places them
fn latent(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "LATENT MAP");
    let points = &st.model.latent;
    if points.is_empty() || area.width < 8 || area.height < 2 {
        return text(buf, area, 0, 0, "NO MAP YET", fg(theme::FAINT));
    }
    let span = |values: Vec<f32>| {
        let low = values.iter().copied().fold(f32::INFINITY, f32::min);
        let high = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        (low, (high - low).max(1e-6))
    };
    let (x0, width) = span(points.iter().map(|point| point.1).collect());
    let (y0, height) = span(points.iter().map(|point| point.2).collect());

    for named in [false, true] {
        for (sym, x, y) in points {
            let col = ((x - x0) / width * (area.width - 7) as f32) as u16;
            let row = ((1.0 - (y - y0) / height) * (area.height - 1) as f32) as u16;
            let top_five = st.model.ranking.iter().take(5).any(|ranked| ranked.sym == *sym);
            match (named, top_five) {
                (true, true) => text(buf, area, col, row, &format!("● {sym}"), fg(theme::ACCENT)),
                (false, false) => text(buf, area, col, row, "·", fg(theme::DIM)),
                _ => {}
            }
        }
    }
}

//  what the jmodel is currently doign
pub fn activity(st: &State, app: &App) -> (String, Color) {
    let breathe = |color| theme::blend(theme::FAINT, color, 0.4 + 0.6 * app.pulse());
    if st.mode == Mode::Standalone {
        ("NO MODEL: STANDALONE".into(), theme::DIM)
    } else if !st.model.connected {
        ("WAITING FOR THE MODEL".into(), breathe(theme::CAUTION))
    } else if WORKING.contains(&st.model.status.as_str()) {
        (st.model.status.to_uppercase(), breathe(theme::ACCENT))
    } else if st.model.status.is_empty() {
        ("CONNECTED".into(), theme::GO)
    } else {
        (st.model.status.to_uppercase(), theme::GO)
    }
}

//  model status line
pub fn status(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let (doing, color) = activity(st, app);
    text(buf, area, 0, 0, "●", fg(color));
    text(buf, area, 2, 0, &doing, fg(theme::TEXT));
}

pub fn ranking(buf: &mut Buffer, area: Rect, st: &State, limit: usize) {
    if st.model.ranking.is_empty() {
        return text(buf, area, 0, 0, "NO RANKING YET", fg(theme::FAINT));
    }
    let width = area.width.saturating_sub(30);
    let rows = limit.min(area.height as usize);
    for (row, ranked) in st.model.ranking.iter().take(rows).enumerate() {
        let chosen = ranked.action != "wait";
        let (name, color) = if chosen { (theme::TEXT, theme::ACCENT) } else { (theme::DIM, theme::DIM) };
        let row = row as u16;
        text(buf, area, 0, row, &format!("{:>2}", row + 1), fg(theme::DIM));
        text(buf, area, 4, row, &ranked.sym, bold(name));
        bar(buf, area, 11, row, width, ranked.conviction, color);
        text(buf, area, 12 + width, row, &format!("{:+5.0} bp", ranked.expected_bp), fg(theme::TEXT));
        text(buf, area, 22 + width, row, &ranked.action.to_uppercase(), fg(color));
    }
}

//  the model's thoughts
pub fn thoughts(buf: &mut Buffer, area: Rect, st: &State) {
    let area = widgets::section(buf, area, "THOUGHTS");
    let mut lines = Vec::new();
    for (age, (t, thought)) in st.model.thoughts.iter().rev().take(area.height as usize).enumerate() {
        let color = if age == 0 { theme::TEXT } else { theme::DIM };
        let time = Span::styled(format!("{}  ", widgets::time(*t, widgets::CLOCK)), fg(theme::FAINT));
        lines.push(Line::from(vec![time, Span::styled(thought.as_str(), fg(color))]));
    }
    Paragraph::new(lines).wrap(Wrap { trim: false }).render(area, buf);
}
