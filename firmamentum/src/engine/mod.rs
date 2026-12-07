//  modules
mod clock;
mod exchange;
mod replay;

//  imports
use std::path::PathBuf;
use std::thread::JoinHandle;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::config::Config;
use crate::state::{ Command, Mode, Shared };

pub fn spawn(
    _config: Config,
    _mode: Mode,
    _recording: Option<PathBuf>,
    _state: Shared,
    _commands: UnboundedReceiver<Command>,
) -> JoinHandle<anyhow::Result<()>> {
    std::thread::spawn(|| Ok(()))
}
