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
    below,
    chart,
    columns,
    readout,
    section,
    text,
};
use super::App;
use crate::state::{ Mode, Ranked, State };

const WORKING: [&str; 3] = ["loading history and news", "thinking", "placing the trade"];
const NOT_YET: &str = "RANKED AT 09:50";
const TREES: f64 = 500.0;
const DRAW_IN_SECONDS: f32 = 2.0;

pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &mut App) {
    let model = &st.model;

    if !model.connected {
        return status(buf, area, st, app);
    }

    let [top, rest] = Layout::vertical([Constraint::Length(5), Constraint::Fill(1)]).areas(area);
    readouts(buf, top, st, app);

    if model.field.is_empty() {
        text(buf, rest, 0, 0, NOT_YET, fg(theme::FAINT));
        return thoughts(buf, below(rest, 2), st);
    }

    let shown = if rest.height < 36 { 5 } else { 10 };
    let thirds = [Constraint::Percentage(26), Constraint::Percentage(40), Constraint::Fill(1)];
    let [left, middle, right] = Layout::horizontal(thirds).spacing(5).areas(rest);
    let halves = [Constraint::Percentage(55), Constraint::Fill(1)];
    let [list, stream] = Layout::vertical(halves).spacing(1).areas(left);

    let rows = [Constraint::Fill(1), Constraint::Length(9)];
    let [map, histogram] = Layout::vertical(rows).spacing(1).areas(middle);
    let voters = model.votes.len().min(shown) as u16 + 4;
    let inputs = model.contributions.len().min(shown) as u16 + 3;
    let rows = [Constraint::Length(voters), Constraint::Length(inputs), Constraint::Fill(1)];
    let [votes, why, trees] = Layout::vertical(rows).areas(right);

    let list = section(buf, list, "RANKING");
    ranking(buf, list, st, usize::MAX);
    thoughts(buf, stream, st);
    field(buf, map, st);
    distribution(buf, histogram, st);
    vote(buf, votes, st, shown);

    let why = section(buf, why, "WHY THIS STOCK  bp EACH INPUT ADDED");
    contributions(buf, Rect { height: why.height.min(shown as u16), ..why }, &model.contributions);
    growth(buf, trees, st, app);
}

//  the stock the trees chose
fn pick(st: &State) -> Option<&Ranked> {
    let ranking = &st.model.ranking;
    ranking.iter().find(|ranked| ranked.action != "wait").or(ranking.first())
}

fn readouts(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let model = &st.model;
    let (doing, color) = activity(st, app);
    let [c1, c2, c3, c4, c5] = columns(area);
    readout(buf, c1, "STATUS", &doing, "", color);

    let Some(pick) = pick(st) else { return };
    readout(buf, c2, "PICK", &pick.sym, "", theme::ACCENT);
    readout(buf, c3, "EXPECTED", &format!("{:+.0}", pick.expected_bp), "bp", theme::TEXT);

    text(buf, c3, 0, 2, "AGAINST THE FIELD", fg(theme::DIM));
    agreement(buf, c4, model.votes.first().map_or(&[], |(_, votes)| votes));
    readout(buf, c5, "SCORING TIME", &format!("{:.0}", model.infer_ms), "ms", theme::TEXT);
}

//  how far the tree models agree about one stock
fn agreement(buf: &mut Buffer, area: Rect, votes: &[f32]) {
    if votes.is_empty() {
        return readout(buf, area, "MODELS AGREE", NOT_YET, "", theme::DIM);
    }

    let up = votes.iter().filter(|vote| **vote > 0.0).count();
    let (side, way) = if 2 * up >= votes.len() { (up, "UP") } else { (votes.len() - up, "DOWN") };
    let (low, high) = span(votes.iter().copied());

    readout(buf, area, "MODELS AGREE", &format!("{side} of {}", votes.len()), way, theme::TEXT);
    text(buf, area, 0, 2, &format!("{:.0} bp APART", high - low), fg(theme::DIM));
}

fn span(values: impl Iterator<Item = f32>) -> (f32, f32) {
    values.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), v| (low.min(v), high.max(v)))
}

fn vote_range<'a>(votes: impl Iterator<Item = &'a f32>) -> (f32, f32) {
    let (low, high) = span(votes.copied());
    (low.min(0.0), high.max(0.0))
}

fn on_scale(value: f32, (low, high): (f32, f32), width: u16) -> u16 {
    let last = width.saturating_sub(1);
    (((value - low) / (high - low).max(1e-6) * last as f32).round() as u16).min(last)
}

fn typical(values: impl Iterator<Item = f32>) -> (f32, f32) {
    let mut sorted: Vec<f32> = values.collect();
    sorted.sort_by(f32::total_cmp);
    let edge = sorted.len() / 50;
    (sorted[edge], sorted[sorted.len() - 1 - edge])
}

fn vote_scale(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, width: u16, votes: &[f32], range: (f32, f32)) {
    text(buf, area, dx, dy, &"─".repeat(width as usize), fg(theme::FAINT));

    for vote in votes {
        text(buf, area, dx + on_scale(*vote, range, width), dy, "┃", fg(theme::TEXT));
    }

    let mean = votes.iter().sum::<f32>() / votes.len().max(1) as f32;
    text(buf, area, dx + on_scale(mean, range, width), dy, "◆", bold(theme::ACCENT));
}

fn vote_axis(buf: &mut Buffer, area: Rect, dx: u16, dy: u16, width: u16, range: (f32, f32)) {
    let high = format!("{:+.0} bp", range.1);
    let zero = on_scale(0.0, range, width);

    text(buf, area, dx, dy, &format!("{:+.0}", range.0), fg(theme::DIM));
    text(buf, area, (dx + width).saturating_sub(high.len() as u16), dy, &high, fg(theme::DIM));

    if zero > 6 && zero + 10 < width {
        text(buf, area, dx + zero, dy, "0", fg(theme::DIM));
    }
}

fn vote(buf: &mut Buffer, area: Rect, st: &State, limit: usize) {
    let area = section(buf, area, "THE VOTE  ┃ EACH TREE MODEL  ◆ THEIR MEAN");
    let votes = &st.model.votes;
    let range = vote_range(votes.iter().take(limit).flat_map(|(_, votes)| votes));
    let width = area.width.saturating_sub(16);

    for (row, (sym, votes)) in votes.iter().take(limit).enumerate() {
        let mean = votes.iter().sum::<f32>() / votes.len().max(1) as f32;
        let name = if row == 0 { bold(theme::TEXT) } else { fg(theme::DIM) };

        text(buf, area, 0, row as u16, sym, name);
        vote_scale(buf, area, 7, row as u16, width, votes, range);
        text(buf, area, 8 + width, row as u16, &format!("{mean:+5.0} bp"), fg(theme::TEXT));
    }

    vote_axis(buf, area, 7, votes.len().min(limit) as u16, width, range);
}

fn contributions(buf: &mut Buffer, area: Rect, inputs: &[(String, f32)]) {
    let peak = inputs.iter().fold(1e-6_f32, |peak, (_, bp)| peak.max(bp.abs()));
    let label = (area.width / 2).min(30);
    let half = area.width.saturating_sub(label + 8) / 2;

    for (row, (name, bp)) in inputs.iter().take(area.height as usize).enumerate() {
        let row = row as u16;
        let name: String = name.replace('_', " ").to_uppercase().chars().take(label as usize - 1).collect();
        let length = ((bp.abs() / peak * half as f32).round() as u16).max(1);

        text(buf, area, 0, row, &name, fg(theme::DIM));
        text(buf, area, label + half, row, "│", fg(theme::FAINT));

        if *bp >= 0.0 {
            text(buf, area, label + half + 1, row, &"━".repeat(length as usize), fg(theme::GO));
        } else {
            text(buf, area, label + half - length, row, &"━".repeat(length as usize), fg(theme::FAULT));
        }

        text(buf, area, label + 2 * half + 2, row, &format!("{bp:+6.1}"), fg(theme::TEXT));
    }
}

fn field(buf: &mut Buffer, area: Rect, st: &State) {
    let points = &st.model.field;
    let title = format!("THE FIELD  {} STOCKS  ↑ EXPECTED bp  → DAILY VOLATILITY", points.len());
    let area = section(buf, area, &title);

    if area.width < 24 || area.height < 4 {
        return;
    }

    let plot = Rect { x: area.x + 8, width: area.width - 8, height: area.height - 1, ..area };

    let named = |sym: &str| st.model.ranking.iter().take(5).any(|ranked| ranked.sym == sym);
    let leaders = || points.iter().filter(|point| named(&point.0));
    let (left, right) = typical(points.iter().map(|point| point.1));
    let (low, high) = typical(points.iter().map(|point| point.2));
    let across = leaders().fold((left, right), |(l, r), point| (l.min(point.1), r.max(point.1)));
    let up = leaders().fold((low.min(0.0), high.max(0.0)), |(l, h), point| (l.min(point.2), h.max(point.2)));

    let column = |volatility: f32| on_scale(volatility, across, plot.width - 7);
    let row = |bp: f32| plot.height - 1 - on_scale(bp, up, plot.height);

    text(buf, plot, 0, row(0.0), &"─".repeat(plot.width as usize), fg(theme::FAINT));
    text(buf, area, 0, 0, &format!("{:+.0} bp", up.1), fg(theme::DIM));
    text(buf, area, 0, row(0.0), "0", fg(theme::DIM));
    text(buf, area, 0, plot.height - 1, &format!("{:+.0}", up.0), fg(theme::DIM));

    let widest = format!("{:.1} % A DAY", across.1);
    text(buf, area, 8, plot.height, &format!("{:.1} %", across.0), fg(theme::DIM));
    text(buf, area, area.width - widest.len() as u16, plot.height, &widest, fg(theme::DIM));

    for (_, volatility, bp) in points {
        text(buf, plot, column(*volatility), row(*bp), "·", fg(theme::DIM));
    }

    let mut taken: Vec<(u16, u16, u16)> = Vec::new();
    for (place, ranked) in st.model.ranking.iter().take(5).enumerate() {
        let Some((sym, volatility, bp)) = points.iter().find(|point| point.0 == ranked.sym) else { continue };
        let (x, y, width) = (column(*volatility), row(*bp), sym.len() as u16 + 2);
        let clash = taken.iter().any(|(tx, ty, tw)| *ty == y && x < tx + tw + 1 && *tx < x + width + 1);
        let style = if place == 0 { bold(theme::ACCENT) } else { fg(theme::ACCENT) };

        if clash && x + 1 >= width {
            text(buf, plot, x + 1 - width, y, &format!("{sym} ●"), style);
            taken.push((x + 1 - width, y, width));
        } else {
            text(buf, plot, x, y, &format!("● {sym}"), style);
            taken.push((x, y, width));
        }
    }
}

//  score distribution from the trees with the pick being marked
fn distribution(buf: &mut Buffer, area: Rect, st: &State) {
    const LEVELS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    let area = section(buf, area, "SCORE DISTRIBUTION");
    let scores = &st.model.scores;

    if scores.is_empty() || area.width < 12 || area.height < 3 {
        return;
    }

    let (low, high) = typical(scores.iter().copied());
    let range = (low, high.max(scores[0]));
    let rows = area.height - 2;
    let mut counts = vec![0_u16; area.width as usize];

    for score in scores {
        counts[on_scale(*score, range, area.width) as usize] += 1;
    }

    let peak = counts.iter().copied().max().unwrap_or(1).max(1);
    let chosen = pick(st).map(|pick| (on_scale(pick.expected_bp, range, area.width), &pick.sym));

    for (bin, count) in counts.iter().enumerate() {
        let eighths = (*count as f32 / peak as f32 * (rows * 8) as f32).ceil() as u16;
        let marked = chosen.is_some_and(|(at, _)| at as usize == bin);
        let color = if marked { theme::ACCENT } else { theme::DIM };

        for row in 0..rows {
            let level = eighths.saturating_sub(8 * row).min(8) as usize;
            text(buf, area, bin as u16, rows - 1 - row, LEVELS[level], fg(color));
        }
    }

    if let Some((at, sym)) = chosen {
        let label = format!("{sym} ▲");
        text(
            buf,
            area,
            (at + 1).saturating_sub(label.chars().count() as u16),
            rows,
            &label,
            fg(theme::ACCENT),
        );
    }

    let high = format!("{:+.0} bp", range.1);
    text(buf, area, 0, rows + 1, &format!("{:+.0} bp", range.0), fg(theme::DIM));
    text(buf, area, area.width - high.len() as u16, rows + 1, &high, fg(theme::DIM));
}

//  the pick's score as each tree model adds its trees
fn growth(buf: &mut Buffer, area: Rect, st: &State, app: &mut App) {
    let area = section(buf, area, "GROWING THE SCORE  bp AS EACH MODEL ADDS ITS TREES");
    let models = &st.model.growth;

    if models.is_empty() {
        return;
    }

    let mut lines: Vec<Vec<(f64, f64)>> = Vec::new();

    for scores in models {
        let step = TREES / (scores.len().max(2) - 1) as f64;
        lines.push(scores.iter().enumerate().map(|(i, bp)| (i as f64 * step, *bp as f64)).collect());
    }

    let mut series: Vec<(&[(f64, f64)], Color)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let shade = i as f32 / (lines.len().max(2) - 1) as f32;
        series.push((line, theme::blend(theme::DIM, theme::ACCENT, shade)));
    }

    chart(buf, area, &series, ["0 TREES".to_string(), format!("{TREES:.0}")]);

    let arrived: f32 = models.iter().flatten().sum();
    if app.growth.0 != arrived {
        app.growth = (arrived, app.seconds);
    }

    let drawn = ((app.seconds - app.growth.1) / DRAW_IN_SECONDS).min(1.0);
    let hidden = ((1.0 - drawn) * area.width as f32) as u16;
    for y in area.top()..area.bottom() {
        for x in area.right() - hidden..area.right() {
            buf[(x, y)].set_symbol(" ");
        }
    }
}

//  what the model is doing right now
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

pub fn status(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let (doing, color) = activity(st, app);
    text(buf, area, 0, 0, "●", fg(color));
    text(buf, area, 2, 0, &doing, fg(theme::TEXT));
}

//  the ranking as bars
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
