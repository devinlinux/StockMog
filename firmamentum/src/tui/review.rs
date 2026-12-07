//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };

use super::theme::{ self, bold, fg };
use super::widgets::{ self, bar, columns, readout, section, text };
use super::{ market, App };
use crate::state::{ Review, State };

//  shown in place of a rank before the models have ranked the day's stocks
const NOT_YET: &str = "RANKED AT 09:50";

//  what the models know about one stock, asked for with /
pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let Some(review) = &st.review else {
        let hint = "PRESS / AND TYPE THE SYMBOL OF ONE OF THE STOCKS THE MODEL RANKS TODAY";
        return text(buf, area, 0, 0, hint, fg(theme::DIM));
    };

    if !review.error.is_empty() {
        text(buf, area, 0, 0, &review.sym, bold(theme::TEXT));
        return text(buf, area, 0, 2, &review.error, fg(theme::TEXT));
    }

    if !review.ready {
        let light = theme::blend(theme::FAINT, theme::ACCENT, 0.4 + 0.6 * app.pulse());
        text(buf, area, 0, 0, &review.sym, bold(theme::TEXT));
        text(buf, area, 0, 2, "●", fg(light));
        return text(buf, area, 2, 2, "ASKING THE MODEL", fg(theme::TEXT));
    }

    let [top, rest] = Layout::vertical([Constraint::Length(5), Constraint::Fill(1)]).areas(area);
    let thirds = [Constraint::Percentage(36), Constraint::Percentage(28), Constraint::Fill(1)];
    let [left, middle, _news] = Layout::horizontal(thirds).spacing(5).areas(rest);
    let steps = review.reasoner_ranks.len().max(1) as u16 + 3;
    let kinds = review.evidence.len().max(1) as u16 + 3;
    let rows = [Constraint::Length(steps), Constraint::Length(kinds), Constraint::Fill(1)];
    let [reasoning, evidence, facts] = Layout::vertical(rows).areas(middle);

    readouts(buf, top, st, review);
    price_today(buf, left, st, review);
    rank_by_step(buf, reasoning, review);
    what_it_read(buf, evidence, review);
    fact_list(buf, facts, review);
}

//  the price, both models' ranks, and the tone of the news
fn readouts(buf: &mut Buffer, area: Rect, st: &State, review: &Review) {
    let [c1, c2, c3, c4, c5, c6] = columns(area);
    let field = format!("of {}", review.ranked);
    readout(buf, c1, "STOCK", &review.sym, "", theme::ACCENT);

    match st.quotes.get(&review.sym) {
        Some(quote) => {
            let change = widgets::change(quote.last, market::base(quote));
            readout(buf, c2, "LAST", &format!("{:.2}", quote.last), "USD", theme::TEXT);
            text(buf, c2, 0, 2, &format!("{change:+.2} % TODAY"), fg(theme::sign(change)));
        }
        None => readout(buf, c2, "LAST", "NO QUOTE YET", "", theme::DIM),
    }

    if review.tree_rank > 0 {
        readout(buf, c3, "TREES RANK", &review.tree_rank.to_string(), &field, theme::TEXT);
        text(buf, c3, 0, 2, &format!("{:+.0} bp EXPECTED", review.expected_bp), fg(theme::DIM));
    } else {
        readout(buf, c3, "TREES RANK", NOT_YET, "", theme::DIM);
    }

    match review.reasoner_ranks.last() {
        Some(rank) => {
            readout(buf, c4, "REASONER RANK", &rank.to_string(), &field, theme::TEXT);
            let risk = format!("{:.0} % LOSS RISK", review.loss_risk * 100.0);
            text(buf, c4, 0, 2, &risk, fg(theme::DIM));
        }
        None => readout(buf, c4, "REASONER RANK", NOT_YET, "", theme::DIM),
    }

    tone_readout(buf, c5, "TONE, WEEK", review.tone_week, review.headlines_week);
    tone_readout(buf, c6, "TONE, 4 WEEKS", review.tone_month, review.headlines_month);
}

//  average news tone from -1 to 1 and the number of headlines behind it
fn tone_readout(buf: &mut Buffer, area: Rect, label: &str, tone: f32, headlines: u32) {
    if headlines == 0 {
        return readout(buf, area, label, "NO NEWS", "", theme::DIM);
    }
    readout(buf, area, label, &format!("{tone:+.2}"), "", theme::sign(tone as f64));
    text(buf, area, 0, 2, &format!("{headlines} HEADLINES"), fg(theme::DIM));
}

fn price_today(buf: &mut Buffer, area: Rect, st: &State, review: &Review) {
    let area = section(buf, area, "PRICE TODAY");
    match st.quotes.get(&review.sym) {
        Some(quote) => widgets::price_chart(buf, area, &quote.closes, market::base(quote)),
        None => text(buf, area, 0, 0, "NO DATA YET", fg(theme::FAINT)),
    }
}

//  the reasoner's rank for this stock after each step
fn rank_by_step(buf: &mut Buffer, area: Rect, review: &Review) {
    let area = section(buf, area, "REASONER RANK BY STEP");
    if review.reasoner_ranks.is_empty() {
        return text(buf, area, 0, 0, NOT_YET, fg(theme::FAINT));
    }

    for (step, rank) in review.reasoner_ranks.iter().enumerate() {
        //  a longer bar is a better rank
        let standing = 1.0 - (*rank as f32 - 1.0) / (review.ranked.max(2) as f32 - 1.0);
        let row = step as u16;
        text(buf, area, 0, row, &format!("STEP {}", step + 1), fg(theme::DIM));
        text(buf, area, 8, row, &format!("{rank:>4}"), fg(theme::TEXT));
        bar(buf, area, 14, row, area.width.saturating_sub(14), standing, theme::ACCENT);
    }
}

//  what the reasoner read for this stock as shares that sum to 1
fn what_it_read(buf: &mut Buffer, area: Rect, review: &Review) {
    let area = section(buf, area, "WHAT THE REASONER READ");
    if review.evidence.is_empty() {
        return text(buf, area, 0, 0, NOT_YET, fg(theme::FAINT));
    }

    let width = area.width.saturating_sub(26);
    for (row, (kind, share)) in review.evidence.iter().enumerate() {
        let row = row as u16;
        let kind: String = kind.to_uppercase().chars().take(17).collect();
        text(buf, area, 0, row, &kind, fg(theme::DIM));
        bar(buf, area, 19, row, width, *share, theme::ACCENT);
        text(buf, area, 20 + width, row, &format!("{:>4.0} %", share * 100.0), fg(theme::TEXT));
    }
}

//  other numbers the models use with the label on the left and the value on the right
fn fact_list(buf: &mut Buffer, area: Rect, review: &Review) {
    let area = section(buf, area, "FACTS");
    for (row, (label, value)) in review.facts.iter().enumerate() {
        let value = format!(" {value}");
        let x = area.width.saturating_sub(value.chars().count() as u16);
        text(buf, area, 0, row as u16, &label.to_uppercase(), fg(theme::DIM));
        text(buf, area, x, row as u16, &value, fg(theme::TEXT));
    }
}
