//  modules
mod theme;
mod widgets;
mod flight;
mod model;
mod market;
mod account;
mod review;

//  imports
use std::time::{ Duration, Instant };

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
use ratatui::DefaultTerminal;

use tokio::sync::mpsc::UnboundedSender;

use theme::{bold, fg};
use widgets::{ text, CLOCK };
use crate::state::{
    Command,
    Mode,
    Session,
    Shared,
    State
};

const FRAME: Duration = Duration::from_micros(16_667);
const TABS: [&str; 5] = [ "FLIGHT", "MARKET", "MODEL", "ACCOUNT", "REVIEW" ];
const REVIEW_TAB: usize = 4;

const SPEEDS: [f64; 5] = [1.0, 10.0, 60.0, 600.0, 0.0];

type Commands = UnboundedSender<Command>;

const BREATH_SECONDS: f32 = 3.0;

#[derive(Default)]
pub struct App {
    tab: usize,
    selected: String,
    listed: Vec<String>,
    seconds: f32,      //  runtime
    mode: Mode,
    speed: f64,
    prompt: Option<(Prompt, String)>,
}

//  what can be typed in the footer, dollars for a manual buy or a symbol to review
#[derive(Clone, Copy, PartialEq)]
enum Prompt {
    Buy,
    Review,
}

//  run the TUI until the user quits
pub fn run(state: Shared, commands: UnboundedSender<Command>) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    let result = App::default().run(&mut terminal, &state, &commands);
    ratatui::restore();

    let _ = commands.send(Command::Quit);
    result
}

impl App {
    fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        state: &Shared,
        commands: &Commands,
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        let mut next_frame = started;
        loop {
            self.seconds = started.elapsed().as_secs_f32();
            terminal.draw(|frame| self.draw(frame.buffer_mut(), &state.read()))?;
            next_frame = (next_frame + FRAME).max(Instant::now());

            while event::poll(next_frame.saturating_duration_since(Instant::now()))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press && self.on_key(key, commands) {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn draw(&mut self, buf: &mut Buffer, st: &State) {
        buf.set_style(buf.area, fg(theme::TEXT));
        (self.mode, self.speed) = (st.mode, st.replay_speed);

        let page = buf.area.inner(Margin::new(3, 1));
        let rows = [Constraint::Length(5), Constraint::Fill(1), Constraint::Length(1)];
        let [header, body, footer] = Layout::vertical(rows).areas(page);
        self.header(buf, header, st);

        match self.tab {
            0 => flight::draw(buf, body, st, self),
            1 => market::draw(buf, body, st, self),
            2 => model::draw(buf, body, st, self),
            3 => account::draw(buf, body, st),
            4 => review::draw(buf, body, st, self),
            _ => {}
        }

        self.footer(buf, footer);
    }

    //  render the header with the name, mode, clock, countdown, status lights, and tab bar
    fn header(&self, buf: &mut Buffer, area: Rect, st: &State) {
        let session = match st.session {
            Session::Closed => "CLOSED",
            Session::Pre => "PRE-MARKET",
            Session::Open => "OPEN",
            Session::Post => "AFTER HOURS",
        };
        text(buf, area, 0, 0, "FIRMAMENTUM", bold(theme::TEXT));
        text(buf, area, 14, 0, &format!("{:?}", st.mode).to_uppercase(), fg(theme::ACCENT));
        text(buf, area, 28, 0, &format!("{} ET", widgets::time(st.now, CLOCK)), bold(theme::TEXT));
        text(buf, area, 42, 0, session, fg(theme::DIM));
        if let Some((name, seconds)) = next_event(st) {
            text(buf, area, 56, 0, &format!("T-{}", widgets::hms(seconds)), bold(theme::TEXT));
            text(buf, area, 68, 0, name, fg(theme::DIM));
        }
        //  a model that is connected but failed to prepare the day is not GO
        let model_go = st.model.connected && st.model.status != "error";
        let model = (st.mode != Mode::Standalone).then_some(model_go);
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

    //  the keys that work right now or what is being typed
    fn footer(&self, buf: &mut Buffer, area: Rect) {
        if let Some((kind, typed)) = &self.prompt {
            let ask = match kind {
                Prompt::Buy => format!("BUY {}   USD {typed}▏    ENTER CONFIRM    ESC CANCEL", self.selected),
                Prompt::Review => format!("REVIEW   {typed}▏    ENTER SEARCH    ESC CANCEL"),
            };
            return text(buf, area, 0, 0, &ask, fg(theme::ACCENT));
        }

        let mut keys = String::from("1-5 TAB    ↑↓ SELECT    / REVIEW A STOCK    Q QUIT");
        if self.tab == 1 && !self.selected.is_empty() {
            keys += &format!("    R REVIEW {}", self.selected);
        }

        match self.mode {
            Mode::Live => {}
            Mode::Replay => keys += "    SPACE PAUSE    + - SPEED",
            Mode::Standalone => keys += &format!("    B BUY {0}    S SELL {0}", self.selected),
        }

        text(buf, area, 0, 0, &keys, fg(theme::DIM));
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
        0.5 - 0.5 * (self.seconds * std::f32::consts::TAU / BREATH_SECONDS).cos()
    }

    fn select(&mut self, step: isize) {
        let at = self.listed.iter().position(|sym| *sym == self.selected).unwrap_or(0) as isize;
        let to = (at + step).max(0) as usize;

        if let Some(sym) = self.listed.get(to.min(self.listed.len().saturating_sub(1))) {
            self.selected = sym.clone();
        }
    }

    fn next_speed(&self, step: isize) -> f64 {
        let at = SPEEDS.iter().position(|speed| *speed == self.speed).unwrap_or(0) as isize;
        SPEEDS[(at + step).clamp(0, SPEEDS.len() as isize - 1) as usize]
    }

    //  ask the model about a stock and show the review tab where the answer appears
    fn review(&mut self, sym: String) -> Command {
        self.tab = REVIEW_TAB;
        Command::Review(sym)
    }

    fn on_prompt_key(&mut self, key: KeyCode, kind: Prompt, mut typed: String) -> Option<Command> {
        match (key, kind) {
            (KeyCode::Char(c), Prompt::Buy) if c.is_ascii_digit() || c == '.' => typed.push(c),
            (KeyCode::Char(c), Prompt::Review) if c.is_ascii_alphanumeric() || c == '.' => {
                typed.push(c.to_ascii_uppercase())
            }
            (KeyCode::Backspace, _) => drop(typed.pop()),
            (KeyCode::Esc, _) => return None,
            (KeyCode::Enter, Prompt::Buy) => {
                let sym = self.selected.clone();
                return typed.parse().ok().map(|dollars| Command::Buy { sym, dollars });
            }
            (KeyCode::Enter, Prompt::Review) => return (!typed.is_empty()).then(|| self.review(typed)),
            _ => {}
        }

        self.prompt = Some((kind, typed));
        None
    }

    fn on_key(&mut self, key: KeyEvent, commands: &Commands) -> bool {
        //  the engine may have already stopped
        let send = |command| drop(commands.send(command));
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }

        //  while typing every key belongs to the prompt since a symbol may contain q, b, or s
        if let Some((kind, typed)) = self.prompt.take() {
            self.on_prompt_key(key.code, kind, typed).map(send);
            return false;
        }

        let replay = self.mode == Mode::Replay;
        let manual = self.mode == Mode::Standalone && !self.selected.is_empty();
        let on_market = self.tab == 1 && !self.selected.is_empty();

        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char(digit @ '1'..='5') => self.tab = digit as usize - '1' as usize,
            KeyCode::Tab => self.tab = (self.tab + 1) % TABS.len(),
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageUp => self.select(-15),
            KeyCode::PageDown => self.select(15),
            KeyCode::Char('/') => self.prompt = Some((Prompt::Review, String::new())),
            KeyCode::Char('r') if on_market => send(self.review(self.selected.clone())),
            KeyCode::Char(' ') if replay => send(Command::TogglePause),
            KeyCode::Char('+' | '=') if replay => send(Command::SetSpeed(self.next_speed(1))),
            KeyCode::Char('-') if replay => send(Command::SetSpeed(self.next_speed(-1))),
            KeyCode::Char('b') if manual => self.prompt = Some((Prompt::Buy, String::new())),
            KeyCode::Char('s') if manual => send(Command::Sell { sym: self.selected.clone() }),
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
