//  modules

//  imports
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crate::state::{ Command, Shared, State };

//  60fps
const FRAME: Duration = Duration::from_micros(16_667);

pub struct App {
    started: Instant,
}

pub fn run(state: Shared, commands: UnboundedSender<Command>) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    let mut app = App { started: Instant::now() };
    let result = app.run(&mut terminal, &state);
    ratatui::restore();
    let _ = commands.send(Command::Quit);
    result
}

impl App {
    fn run(&mut self, terminal: &mut ratatui::DefaultTerminal, state: &Shared) -> anyhow::Result<()> {
        loop {
            let frame_start = Instant::now();
            terminal.draw(|frame| self.draw(frame.buffer_mut(), &state.read()))?;

            while event::poll(FRAME.saturating_sub(frame_start.elapsed()))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press && self.on_key(key.code) {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn draw(&mut self, buf: &mut Buffer, _state: &State) {
        let seconds = self.started.elapsed().as_secs();
        buf.set_string(2, 1, format!("FIRMAMENTUM  up {seconds} s"), ratatui::style::Style::default());
    }

    fn on_key(&mut self, key: KeyCode) -> bool {
        matches!(key, KeyCode::Char('q') | KeyCode::Esc)
    }
}
