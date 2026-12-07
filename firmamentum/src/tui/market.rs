//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };

use super::theme::{ self, bold, fg };
use super::widgets::{
    self,
    below,
    columns,
    compact,
    readout,
    section,
    sparkline,
    text
};
use super::App;
use crate::state::{ Quote, State };

//  a symbol with its quote and change since the previous close in percent
type Row<'a> = (&'a String, &'a Quote, f64);

pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &mut App) {
    let mut rows: Vec<Row> = Vec::new();
    for (sym, quote) in &st.quotes {
        rows.push((sym, quote, widgets::change(quote.last, base(quote))));
    }
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    app.listed = rows.iter().map(|row| row.0.clone()).collect();
    if !st.quotes.contains_key(&app.selected) {
        let held = st.account.positions.first().map(|position| position.sym.clone());
        app.selected = held.or(app.listed.first().cloned()).unwrap_or_default();
    }
    let columns = [Constraint::Length(62), Constraint::Fill(1)];
    let [list, detail] = Layout::horizontal(columns).spacing(5).areas(area);
    movers(buf, list, &rows, st, &app.selected);
    if let Some(quote) = st.quotes.get(&app.selected) {
        selected(buf, detail, &app.selected, quote);
    }
}

//  the price a symbol's change is measured from
pub fn base(quote: &Quote) -> f64 {
    if quote.prev_close > 0.0 {
        quote.prev_close
    } else {
        quote.open
    }
}

//  the list with biggest gains first
fn movers(buf: &mut Buffer, area: Rect, rows: &[Row], st: &State, selected: &str) {
    let area = section(buf, area, &format!("MOVERS  {} SYMBOLS", rows.len()));
    let heading = format!("{:<8}{:>10}{:>11}  {:<20}{:>9}", "SYMBOL", "LAST", "CHANGE", "TODAY", "VOLUME");
    text(buf, area, 2, 0, &heading, fg(theme::DIM));
    let body = below(area, 2);
    let height = body.height as usize;
    let at = rows.iter().position(|row| row.0 == selected).unwrap_or(0);
    let first = at.saturating_sub(height / 2).min(rows.len().saturating_sub(height));
    for (row, (sym, quote, change)) in rows.iter().skip(first).take(height).enumerate() {
        let row = row as u16;
        let chosen = sym.as_str() == selected;
        let held = st.account.positions.iter().any(|position| position.sym == **sym);
        if chosen {
            text(buf, body, 0, row, "▸", fg(theme::ACCENT));
        }
        let name = if chosen || held { bold(theme::TEXT) } else { fg(theme::DIM) };
        text(buf, body, 2, row, sym, name);
        if held {
            text(buf, body, 8, row, "●", fg(theme::ACCENT));
        }
        text(buf, body, 10, row, &format!("{:>10.2}", quote.last), fg(theme::TEXT));
        text(buf, body, 22, row, &format!("{change:>+7.2} %"), fg(theme::sign(*change)));
        let trace = if chosen { theme::ACCENT } else { theme::DIM };
        text(buf, body, 33, row, &sparkline(&quote.closes, 20), fg(trace));
        text(buf, body, 55, row, &format!("{:>7}", compact(quote.volume)), fg(theme::DIM));
    }
}

//  readouts and today's price chart for the selected symbol
fn selected(buf: &mut Buffer, area: Rect, sym: &str, quote: &Quote) {
    let area = section(buf, area, sym);
    let change = widgets::change(quote.last, base(quote));
    let spread = (quote.ask - quote.bid) / quote.bid.max(1e-9) * 1e4;
    let [c1, c2, c3, c4, c5, c6] = columns(area);
    readout(buf, c1, "LAST", &format!("{:.2}", quote.last), "USD", theme::TEXT);
    readout(buf, c2, "CHANGE", &format!("{change:+.2}"), "%", theme::sign(change));
    readout(buf, c3, "BID", &format!("{:.2}", quote.bid), "", theme::TEXT);
    readout(buf, c4, "ASK", &format!("{:.2}", quote.ask), "", theme::TEXT);
    readout(buf, c5, "SPREAD", &format!("{spread:.1}"), "bp", theme::TEXT);
    readout(buf, c6, "VOLUME", &compact(quote.volume), "", theme::TEXT);
    widgets::price_chart(buf, below(area, 4), &quote.closes, base(quote));
}
