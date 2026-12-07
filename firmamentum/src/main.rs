//  modules
mod engine;
mod tui;

mod config;
mod state;

//  imports
use std::path::PathBuf;
use std::io::IsTerminal;
use state::{ Mode, Shared, State };

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let (mode, recording) = match args.as_slice() {
        [] => (Mode::Live, None),
        ["standalone"] => (Mode::Standalone, None),
        ["replay", dir] => (Mode::Replay, Some(PathBuf::from(dir))),
        _ => anyhow::bail!("usage: firmamentum [standalone | replay <dir>]"),
    };

    let config = config::Config::load()?;
    let state = Shared::new(State { mode, ..State::default() }.into());
    let (commands, inbox) = tokio::sync::mpsc::unbounded_channel();
    let engine = engine::spawn(config, mode, recording, state.clone(), inbox);

    if std::io::stdout().is_terminal() {
        tui::run(state, commands)?;
        engine.join().expect("engine thread panicked")?;
    } else {
        engine.join().expect("engine thread panicked")?;
        let state = state.read();
        for order in &state.orders {
            println!(
                "{:?} {} {:.4} @ {:.4} {}",
                order.side, order.sym, order.qty, order.fill_px, order.status
            );
        }
        println!("final equity {:.2}", state.account.equity);
    }

    Ok(())
}
