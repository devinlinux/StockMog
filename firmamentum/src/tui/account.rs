//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };

use super::theme::{ self, fg };
use super::widgets::{
    self,
    columns,
    money,
    readout,
    section,
    text,
};
use crate::state::{Side, State};

pub fn draw(buf: &mut Buffer, area: Rect, st: &State) {
    let account = &st.account;
    let invested: f64 = account.positions.iter().map(|position| position.mkt_value).sum();
    let settling: f64 = account.cash_unsettled.iter().map(|(amount, _)| amount).sum();
    let total = widgets::change(account.equity, account.start_cash);
    let rows = [Constraint::Length(4), Constraint::Length(5), Constraint::Fill(1)];
    let [top, split, rest] = Layout::vertical(rows).areas(area);
    let halves = [Constraint::Percentage(50), Constraint::Fill(1)];
    let [left, right] = Layout::horizontal(halves).spacing(5).areas(rest);
    let [holdings, pending] = Layout::vertical(halves).areas(left);

    let [c1, c2, c3, c4, c5] = columns(top);
    readout(buf, c1, "EQUITY", &money(account.equity), "USD", theme::TEXT);
    readout(buf, c2, "INVESTED", &money(invested), "USD", theme::TEXT);
    readout(buf, c3, "CASH SETTLED", &money(account.cash_settled), "USD", theme::TEXT);
    readout(buf, c4, "CASH SETTLING", &money(settling), "USD", theme::TEXT);
    readout(buf, c5, "SINCE START", &format!("{total:+.2}"), "%", theme::sign(total));
    allocation(buf, split, st, invested, settling);
    positions(buf, holdings, st);
    settlement(buf, pending, st);
    orders(buf, right, st);
}

//  one bar for the entire account with invested, settled cash, and cash in the process of settling
fn allocation(buf: &mut Buffer, area: Rect, st: &State, invested: f64, settling: f64) {
    let area = section(buf, area, "ALLOCATION");
    let settled = st.account.cash_settled;
    let whole = (invested + settled + settling).max(1e-9);
    let parts = [
        ("INVESTED", invested, theme::ACCENT),
        ("SETTLED", settled, theme::TEXT),
        ("SETTLING", settling, theme::CAUTION),
    ];
    let mut x = 0;
    for (i, (name, amount, color)) in parts.into_iter().enumerate() {
        let width = (amount / whole * area.width as f64).round() as u16;
        text(buf, area, x, 0, &"━".repeat(width as usize), fg(color));
        x += width;
        let legend = i as u16 * 24;
        text(buf, area, legend, 1, "●", fg(color));
        text(
            buf,
            area,
            legend + 2,
            1,
            &format!("{name} {:.0} %", (amount / whole * 100.0).abs()),
            fg(theme::DIM),
        );
    }
}

fn positions(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "POSITIONS");
    if st.account.positions.is_empty() {
        return text(buf, area, 0, 0, "NO POSITIONS", fg(theme::FAINT));
    }
    let heading =
        format!("{:<7}{:>11}{:>9}{:>11}{:>10}{:>9}", "SYMBOL", "SHARES", "PAID", "VALUE", "GAIN", "LOCKED");
    text(buf, area, 0, 0, &heading, fg(theme::DIM));
    for (row, p) in st.account.positions.iter().enumerate() {
        let row = row as u16 + 2;
        let holding = format!("{:<7}{:>11.4}{:>9.2}{:>11}", p.sym, p.qty, p.avg_px, money(p.mkt_value));
        text(buf, area, 0, row, &holding, fg(theme::TEXT));
        text(buf, area, 38, row, &format!("{:>10}", money(p.unrealized)), fg(theme::sign(p.unrealized)));
        // Shares bought with unsettled cash cannot be sold until that cash settles.
        text(buf, area, 48, row, &format!("{:>9.2}", p.locked_qty), fg(theme::DIM));
    }
}

fn settlement(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "SETTLEMENT");
    if st.account.cash_unsettled.is_empty() {
        return text(buf, area, 0, 0, "ALL CASH IS SETTLED", fg(theme::FAINT));
    }
    for (row, (amount, settles)) in st.account.cash_unsettled.iter().enumerate() {
        let wait = widgets::hms((settles - st.now) / 1_000_000_000);
        let line = format!(
            "{:>11} USD    SETTLES {}    IN {wait}",
            money(*amount),
            widgets::time(*settles, widgets::STAMP)
        );
        text(buf, area, 0, row as u16, &line, fg(theme::TEXT));
    }
}

//  ever order of the run
fn orders(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, &format!("ORDERS  {}", st.orders.len()));
    for (row, order) in st.orders.iter().rev().take(area.height as usize).enumerate() {
        let row = row as u16;
        let side = if order.side == Side::Buy { "BUY" } else { "SELL" };
        let how = if order.at_open { "AT OPEN" } else { "MARKET" };
        let outcome = match order.status.as_str() {
            "filled" => theme::GO,
            "rejected" => theme::FAULT,
            "pending" => theme::CAUTION,
            _ => theme::DIM,
        };
        let what = format!("{side:<5}{:<6}{:>10.4} @ {:>8.2}  {how}", order.sym, order.qty, order.fill_px);
        text(buf, area, 0, row, &widgets::time(order.t, widgets::STAMP), fg(theme::DIM));
        text(buf, area, 14, row, &what, fg(theme::TEXT));
        text(buf, area, 57, row, &order.status.to_uppercase(), fg(outcome));
        text(buf, area, 67, row, &order.note, fg(theme::DIM));
    }
}
