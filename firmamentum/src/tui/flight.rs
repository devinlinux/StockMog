//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};

use super::theme::{self, fg};
use super::widgets::{self, bar, chart, columns, money, readout, section, sparkline, text};
use super::{model, App};
use crate::state::{Session, Side, State};

//  the day's plan in new york time
const SEQUENCE: [(u32, &str); 4] = [
    (560, "SELL AT THE OPEN"),
    (570, "MARKET OPEN"),
    (590, "DECIDE AND BUY"),
    (960, "CLOSE, HOLD OVERNIGHT"),
];

//  the daily return goal
const DAILY_GOAL: f64 = 1.0;

pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let [top, rest] = Layout::vertical([Constraint::Length(5), Constraint::Fill(1)]).areas(area);
    let columns = [Constraint::Percentage(60), Constraint::Fill(1)];
    let [left, right] = Layout::horizontal(columns).spacing(5).areas(rest);
    let rows = [Constraint::Percentage(58), Constraint::Fill(1)];
    let [equity, position] = Layout::vertical(rows).spacing(1).areas(left);
    let rows = [Constraint::Length(7), Constraint::Length(10), Constraint::Fill(1)];
    let [plan, ranking, thoughts] = Layout::vertical(rows).areas(right);

    telemetry(buf, top, st);
    equity_curve(buf, equity, st);
    position_chart(buf, position, st);
    sequence(buf, plan, st, app);
    let ranking = section(buf, ranking, "MODEL");
    model::status(buf, ranking, st, app);
    model::ranking(buf, widgets::below(ranking, 2), st, 5);
    model::thoughts(buf, thoughts, st);
}

//  the headline readouts: equity, return goal progress, cash and position
fn telemetry(buf: &mut Buffer, area: Rect, st: &State) {
    let account = &st.account;
    let today = widgets::change(account.equity, account.day_start_equity);
    let total = widgets::change(account.equity, account.start_cash);
    let settling: f64 = account.cash_unsettled.iter().map(|(amount, _)| amount).sum();
    let curve: Vec<f32> = st.equity_curve.iter().map(|(_, equity)| *equity as f32).collect();
    let [c1, c2, c3, c4, c5, c6] = columns(area);

    readout(buf, c1, "EQUITY", &money(account.equity), "USD", theme::TEXT);
    text(buf, c1, 0, 2, &sparkline(&curve, 16), fg(theme::ACCENT));
    readout(buf, c2, "TODAY", &format!("{today:+.2}"), "%", theme::sign(today));
    bar(buf, c2, 0, 2, 11, (today / DAILY_GOAL) as f32, theme::ACCENT);
    text(buf, c2, 12, 2, "1 %", fg(theme::DIM));
    readout(buf, c3, "SINCE START", &format!("{total:+.2}"), "%", theme::sign(total));
    readout(buf, c4, "CASH SETTLED", &money(account.cash_settled), "USD", theme::TEXT);
    readout(buf, c5, "CASH SETTLING", &money(settling), "USD", theme::TEXT);
    if let Some((_, settles)) = account.cash_unsettled.first() {
        let wait = widgets::hms((settles - st.now) / 1_000_000_000);
        text(buf, c5, 0, 2, &format!("in {wait}"), fg(theme::DIM));
    }
    match account.positions.first() {
        Some(position) => {
            let weight = position.mkt_value / account.equity.max(1e-9) * 100.0;
            readout(buf, c6, "POSITION", &position.sym, &format!("{weight:.0} %"), theme::ACCENT);
            let gain = format!("{} USD", money(position.unrealized));
            text(buf, c6, 0, 2, &gain, fg(theme::sign(position.unrealized)));
        }
        None => readout(buf, c6, "POSITION", "FLAT", "", theme::DIM),
    }
}

fn equity_curve(buf: &mut Buffer, area: Rect, st: &State) {
    let area = section(buf, area, "EQUITY");
    let curve: Vec<(f64, f64)> = st.equity_curve.iter().enumerate().map(|(i, p)| (i as f64, p.1)).collect();
    let start = st.equity_curve.first().map_or(0, |point| point.0);
    chart(buf, area, &[(&curve, theme::ACCENT)], [widgets::stamp(start), widgets::stamp(st.now)]);
}

//  today's price of the stock held against the price paid for it
fn position_chart(buf: &mut Buffer, area: Rect, st: &State) {
    let Some(position) = st.account.positions.first() else {
        let area = section(buf, area, "POSITION");
        return text(
            buf,
            area,
            0,
            0,
            "FLAT: ONE STOCK IS BOUGHT AT 09:50 AND SOLD AT THE NEXT OPEN",
            fg(theme::FAINT),
        );
    };
    let area = section(buf, area, &format!("POSITION  {}", position.sym));
    let price = st.quotes.get(&position.sym).map(|q| widgets::points(&q.closes)).unwrap_or_default();
    let paid = [(0.0, position.avg_px), (price.len().max(2) as f64 - 1.0, position.avg_px)];
    let ends = ["OPEN".to_string(), "NOW".to_string()];
    chart(buf, area, &[(&paid, theme::DIM), (&price, theme::ACCENT)], ends);
}

//  the daily plan as a checklist
fn sequence(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let area = section(buf, area, "SEQUENCE");
    let minute = widgets::minute_of_day(st.now);

    let day_started = st.now > 0 && (st.session != Session::Closed || minute >= 960);
    let today = widgets::new_york(st.now).date_naive();
    let placed_today = |side: Side| {
        let on_day = |t| widgets::new_york(t).date_naive() == today;
        st.orders.iter().rev().find(|o| o.side == side && o.status != "rejected" && on_day(o.t))
    };
    let mut next = true;
    for (row, (at, step)) in SEQUENCE.iter().enumerate() {
        let done = day_started && minute >= *at;
        let (mark, color) = match (done, next) {
            (true, _) => ("●", theme::GO),
            (false, true) => ("◉", theme::blend(theme::FAINT, theme::ACCENT, 0.4 + 0.6 * app.pulse())),
            (false, false) => ("○", theme::FAINT),
        };
        next &= done;
        let row = row as u16;
        text(buf, area, 0, row, &format!("{:02}:{:02}", at / 60, at % 60), fg(theme::DIM));
        text(buf, area, 8, row, mark, fg(color));
        text(buf, area, 11, row, step, fg(if done { theme::TEXT } else { theme::DIM }));
        let order = match row {
            0 => placed_today(Side::Sell),
            2 => placed_today(Side::Buy),
            _ => None,
        };
        if let Some(order) = order {
            let detail = format!(
                "{} {:.2} @ {:.2}  {}",
                order.sym,
                order.qty,
                order.fill_px,
                order.status.to_uppercase()
            );
            text(buf, area, 35, row, &detail, fg(theme::DIM));
        }
    }
}
