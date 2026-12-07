//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::{ Constraint, Layout, Rect };
use ratatui::style::Color;

use super::theme::{ self, fg };
use super::widgets::{
    self,
    bar,
    columns,
    compact,
    section,
    sparkline,
    text
};
use super::{ model, App };
use crate::state::State;

//  the memory on the GPU that I have
const GPU_MEMORY_MB: f32 = 8192.0;

pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let [top, log] = Layout::vertical([Constraint::Length(10), Constraint::Fill(1)]).areas(area);
    let [feed, process, gpu, console] = columns(top);
    let m = &st.model;

    let feed = section(buf, feed, "FEED");
    let (link, color) = if st.feed.connected { ("CONNECTED", theme::GO) } else { ("DOWN", theme::FAULT) };

    let lag = st.feed.lag_ms;
    let late = if lag > 5000.0 {
        theme::FAULT
    } else if lag > 1000.0 {
        theme::CAUTION
    } else {
        theme::TEXT
    };
    let rates: Vec<f32> = app.rates.iter().copied().collect();
    row(buf, feed, 0, "LINK", link, color);
    row(buf, feed, 1, "MESSAGES", &compact(st.feed.messages as f64), theme::TEXT);
    row(buf, feed, 2, "RATE", &format!("{:.0} /s", st.feed.messages_per_sec), theme::TEXT);
    row(buf, feed, 3, "", &sparkline(&rates, 30), theme::ACCENT);
    row(buf, feed, 4, "LAG", &format!("{lag:.0} ms"), late);

    let process = section(buf, process, "MODEL PROCESS");
    let (doing, color) = model::activity(st, app);
    row(buf, process, 0, "STATUS", &doing, color);
    row(buf, process, 1, "NAME", &m.name, theme::TEXT);
    row(buf, process, 2, "DEVICE", &m.device.to_uppercase(), theme::TEXT);
    row(buf, process, 3, "PARAMETERS", &compact(m.params as f64), theme::TEXT);
    row(buf, process, 4, "INFERENCE", &format!("{:.1} ms", m.infer_ms), theme::TEXT);

    let gpu = section(buf, gpu, "GRAPHICS CARD");
    let hot = if m.gpu_temp_c > 85.0 {
        theme::FAULT
    } else if m.gpu_temp_c > 75.0 {
        theme::CAUTION
    } else {
        theme::ACCENT
    };
    gauge(buf, gpu, 0, "LOAD", m.gpu_util, &format!("{:.0} %", m.gpu_util * 100.0), theme::ACCENT);
    gauge(
        buf,
        gpu,
        1,
        "MEMORY",
        m.gpu_mem_mb / GPU_MEMORY_MB,
        &format!("{:.0} MB", m.gpu_mem_mb),
        theme::ACCENT,
    );
    gauge(buf, gpu, 2, "HEAT", m.gpu_temp_c / 100.0, &format!("{:.0} °C", m.gpu_temp_c), hot);

    let console = section(buf, console, "CONSOLE");
    row(buf, console, 0, "FRAME", &format!("{:.1} ms of 16.7", app.frame_ms), theme::TEXT);
    row(buf, console, 1, "FRAMES", &compact(app.frames as f64), theme::TEXT);
    row(buf, console, 2, "TERMINAL", &format!("{} x {}", buf.area.width, buf.area.height), theme::TEXT);

    let log = section(buf, log, "LOG");
    for (row, (t, line)) in st.log.iter().rev().take(log.height as usize).enumerate() {
        text(buf, log, 0, row as u16, &widgets::time(*t, widgets::CLOCK), fg(theme::DIM));
        text(buf, log, 10, row as u16, line, fg(if row == 0 { theme::TEXT } else { theme::DIM }));
    }
}

fn row(buf: &mut Buffer, area: Rect, dy: u16, label: &str, value: &str, color: Color) {
    text(buf, area, 0, dy, label, fg(theme::DIM));
    text(buf, area, 12, dy, value, fg(color));
}

fn gauge(buf: &mut Buffer, area: Rect, dy: u16, label: &str, fraction: f32, value: &str, color: Color) {
    let width = area.width.saturating_sub(22);
    text(buf, area, 0, dy, label, fg(theme::DIM));
    bar(buf, area, 8, dy, width, fraction, color);
    text(buf, area, 10 + width, dy, value, fg(theme::TEXT));
}
