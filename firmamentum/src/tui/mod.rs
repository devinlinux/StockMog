//  modules
mod theme;
mod widgets;
mod flight;
mod model;
mod market;
mod account;
mod systems;

//  imports
use std::time::{ Duration, Instant };
use std::collections::VecDeque;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    self,
    Event,
    KeyCode,
    KeyEvent,
    KeyEventKind,
    KeyModifiers,
};
use ratatui::layout::{ Constraint, Layout, Margin, Rect };
use ratatui::text::{ Line, Span };
use ratatui::widgets::Widget;

use tokio::sync::mpsc::UnboundedSender;

use theme::{bold, fg};
use widgets::text;
use crate::state::{
    Command,
    Mode,
    Session,
    Shared,
    State
};

const FRAME: Duration = Duration::from_micros(16_667);
const TABS: [&str; 5] = [ "FLIGHT", "MARKET", "MODEL", "ACCOUNT", "SYSTEMS" ];

const SPEEDS: [f64; 5] = [1.0, 10.0, 60.0, 600.0, 0.0];

pub struct App {
    tab: usize,
    selected: String,
    listed: Vec<String>,
    started: Instant,
    frames: u64,
    frame_ms: f32,
    rates: VecDeque<f32>,
    mode: Mode,
    speed: f64,
    prompt: Option<String>,
    commands: UnboundedSender<Command>,
}

//  run the TUI until the user quits
pub fn run(state: Shared, commands: UnboundedSender<Command>) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    let mut app = App::new(commands);
    let result = app.run(&mut terminal, &state);

    ratatui::restore();
    app.send(Command::Quit);
    result
}

impl App {
    fn new(commands: UnboundedSender<Command>) -> App {
        Self {
            tab: 0,
            selected: String::new(),
            listed: Vec::new(),
            started: Instant::now(),
            frames: 0,
            frame_ms: 0.0,
            rates: VecDeque::new(),
            mode: Mode::Live,
            speed: 0.0,
            prompt: None,
            commands,
        }
    }

    fn run(&mut self, terminal: &mut ratatui::DefaultTerminal, state: &Shared) -> anyhow::Result<()> {
        loop {
            let frame_start = Instant::now();
            terminal.draw(|frame| self.draw(frame.buffer_mut(), &state.read()))?;
            self.frame_ms += 0.05 * (frame_start.elapsed().as_secs_f32() * 1000.0 - self.frame_ms);

            while event::poll(FRAME.saturating_sub(frame_start.elapsed()))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press && self.on_key(key) {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn draw(&mut self, buf: &mut Buffer, st: &State) {
        buf.set_style(buf.area, fg(theme::TEXT));
        (self.mode, self.speed) = (st.mode, st.replay_speed);

        self.frames += 1;
        if self.frames % 15 == 0 {
            self.rates.push_back(st.feed.messages_per_sec);
            self.rates.drain(..self.rates.len().saturating_sub(60));
        }

        let page = buf.area.inner(Margin::new(3, 1));
        let rows = [Constraint::Length(5), Constraint::Fill(1), Constraint::Length(1)];
        let [header, body, footer] = Layout::vertical(rows).areas(page);
        self.header(buf, header, st);

        match self.tab {
            0 => flight::draw(buf, body, st, self),
            1 => market::draw(buf, body, st, self),
            2 => model::draw(buf, body, st, self),
            3 => account::draw(buf, body, st),
            4 => systems::draw(buf, body, st, self),
            _ => {}
        }

        self.footer(buf, footer);
    }

    //  render the header with the name, mode, clock, countdown, status lights, and tab bar
    fn header(&self, buf: &mut Buffer, area: Rect, st: &State) {
        let mode = match st.mode {
            Mode::Live => "LIVE",
            Mode::Standalone => "STANDALONE",
            Mode::Replay => "REPLAY",
        };
        let session = match st.session {
            Session::Closed => "CLOSED",
            Session::Pre => "PRE-MARKET",
            Session::Open => "OPEN",
            Session::Post => "AFTER HOURS",
        };
        text(buf, area, 0, 0, "FIRMAMENTUM", bold(theme::TEXT));
        text(buf, area, 14, 0, mode, fg(theme::ACCENT));
        text(buf, area, 28, 0, &format!("{} ET", widgets::clock(st.now)), bold(theme::TEXT));
        text(buf, area, 42, 0, session, fg(theme::DIM));
        if let Some((name, seconds)) = next_event(st) {
            text(buf, area, 56, 0, &format!("T-{}", widgets::hms(seconds)), bold(theme::TEXT));
            text(buf, area, 68, 0, name, fg(theme::DIM));
        }
        let model = (st.mode != Mode::Standalone).then_some(st.model.connected);
        let mut lights = self.light("FEED", Some(st.feed.connected));
        lights.extend(self.light("MODEL", model));
        Line::from(lights).right_aligned().render(Rect { height: 1, ..area }, buf);

        if st.mode == Mode::Replay {
            let playing = if st.finished {
                "FINISHED"
            } else if st.paused {
                "PAUSED"
            } else {
                "PLAYING"
            };

            let speed = if st.replay_speed > 0.0 { format!("{:.0}x", st.replay_speed) } else { "MAX".into() };
            let label = format!("{playing}  {speed}  {:.0} %  ", st.replay_progress * 100.0);
            let x = area.width.saturating_sub(24);
            text(buf, area, x.saturating_sub(label.len() as u16), 2, &label, fg(theme::DIM));
            widgets::bar(buf, area, x, 2, 24, st.replay_progress, theme::ACCENT);
        }

        text(buf, area, 0, 3, &"─".repeat(area.width as usize), fg(theme::FAINT));
        let mut x = 0;
        for (i, name) in TABS.iter().enumerate() {
            let label = format!("{} {name}", i + 1);
            if i == self.tab {
                text(buf, area, x, 2, &label, bold(theme::TEXT));
                text(buf, area, x, 3, &"━".repeat(label.len()), fg(theme::ACCENT));
            } else {
                text(buf, area, x, 2, &label, fg(theme::DIM));
            }
            x += label.len() as u16 + 4;
        }
    }

    //  the keys that work right now or the amount being typed for a manual buy
    fn footer(&self, buf: &mut Buffer, area: Rect) {
        if let Some(dollars) = &self.prompt {
            let ask = format!("BUY {}   USD {dollars}▏    ENTER CONFIRM    ESC CANCEL", self.selected);
            return text(buf, area, 0, 0, &ask, fg(theme::ACCENT));
        }

        let extra = match self.mode {
            Mode::Live => String::new(),
            Mode::Replay => "    SPACE PAUSE    + - SPEED".into(),
            Mode::Standalone => format!("    B BUY {0}    S SELL {0}", self.selected),
        };

        text(buf, area, 0, 0, &format!("1-5 TAB    ↑↓ SELECT    Q QUIT{extra}"), fg(theme::DIM));
    }

    //  simple status light
    fn light(&self, label: &'static str, go: Option<bool>) -> Vec<Span<'static>> {
        let (word, color) = match go {
            Some(true) => ("GO", theme::GO),
            Some(false) => ("NO-GO", theme::blend(theme::FAINT, theme::CAUTION, 0.4 + 0.6 * self.pulse())),
            None => ("OFF", theme::DIM),
        };
        vec![
            Span::styled(format!("    {label} "), fg(theme::DIM)),
            Span::styled(format!("● {word}"), fg(color)),
        ]
    }

    //  basic pulsing animation
    pub fn pulse(&self) -> f32 {
        (self.started.elapsed().as_secs_f32() * 4.0).sin() * 0.5 + 0.5
    }

    fn select(&mut self, step: isize) {
        let at = self.listed.iter().position(|sym| *sym == self.selected).unwrap_or(0) as isize;
        let to = (at + step).max(0) as usize;

        if let Some(sym) = self.listed.get(to.min(self.listed.len().saturating_sub(1))) {
            self.selected = sym.clone();
        }
    }

    //  the engine may have already stopped
    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn change_speed(&self, step: isize) {
        let at = SPEEDS.iter().position(|speed| *speed == self.speed).unwrap_or(0) as isize;
        self.send(Command::SetSpeed(SPEEDS[(at + step).clamp(0, SPEEDS.len() as isize - 1) as usize]));
    }

    fn on_prompt_key(&mut self, key: KeyCode, mut dollars: String) {
        match key {
            KeyCode::Char(c) if c.is_ascii_digit() || c == '.' => dollars.push(c),
            KeyCode::Backspace => drop(dollars.pop()),
            KeyCode::Esc => return,
            KeyCode::Enter => {
                if let Ok(dollars) = dollars.parse() {
                    self.send(Command::Buy { sym: self.selected.clone(), dollars });
                }
                return;
            }
            _ => {}
        }

        self.prompt = Some(dollars);
    }

    fn on_key(&mut self, key: KeyEvent) -> bool {
        if let Some(dollars) = self.prompt.take() {
            self.on_prompt_key(key.code, dollars);
            return false;
        }

        let replay = self.mode == Mode::Replay;
        let manual = self.mode == Mode::Standalone && !self.selected.is_empty();

        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Char(digit @ '1'..='5') => self.tab = digit as usize - '1' as usize,
            KeyCode::Tab => self.tab = (self.tab + 1) % TABS.len(),
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageUp => self.select(-15),
            KeyCode::PageDown => self.select(15),
            KeyCode::Char(' ') if replay => self.send(Command::TogglePause),
            KeyCode::Char('+' | '=') if replay => self.change_speed(1),
            KeyCode::Char('-') if replay => self.change_speed(-1),
            KeyCode::Char('b') if manual => self.prompt = Some(String::new()),
            KeyCode::Char('s') if manual => self.send(Command::Sell { sym: self.selected.clone() }),
            _ => {}
        }
        false
    }
}

//  the seconds until the next step of the trading day
fn next_event(st: &State) -> Option<(&'static str, i64)> {
    const SECOND: i64 = 1_000_000_000;
    let events = if st.session == Session::Open {
        let decide_in = 590 * 60 - widgets::minute_of_day(st.now) as i64 * 60 - (st.now / SECOND) % 60;
        [("DECIDE AND BUY", decide_in), ("MARKET CLOSE", (st.next_close - st.now) / SECOND)]
    } else {
        let open_in = (st.next_open - st.now) / SECOND;
        [("SELL AT THE OPEN", open_in - 600), ("MARKET OPEN", open_in)]
    };
    events.into_iter().find(|(_, seconds)| *seconds > 0 && st.now > 0)
}
