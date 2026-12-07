//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{ Line, Span };
use ratatui::widgets::{ Paragraph, Widget, Wrap };

use super::theme::{self, bold, fg};
use super::widgets::{self, bar, text};
use super::App;
use crate::state::{Mode, State};

//  statuses during which the model is busy - this is when we will use the breathing animation
const WORKING: [&str; 3] = [ "loading history and news", "thinking", "placing the trade" ];

//  what the jmodel is currently doign
pub fn activity(st: &State, app: &App) -> (String, Color) {
    let breathe = |color| theme::blend(theme::FAINT, color, 0.4 + 0.6 * app.pulse());
    if st.mode == Mode::Standalone {
        ("NO MODEL: STANDALONE".into(), theme::DIM)
    } else if !st.model.connected {
        ("WAITING FOR THE MODEL".into(), breathe(theme::CAUTION))
    } else if WORKING.contains(&st.model.status.as_str()) {
        (st.model.status.to_uppercase(), breathe(theme::ACCENT))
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
        let time = Span::styled(format!("{}  ", widgets::clock(*t)), fg(theme::FAINT));
        lines.push(Line::from(vec![time, Span::styled(thought.as_str(), fg(color))]));
    }
    Paragraph::new(lines).wrap(Wrap { trim: false }).render(area, buf);
}
