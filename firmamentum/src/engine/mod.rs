//  imports
use std::path::PathBuf;
use std::thread::JoinHandle;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::config::Config;

pub fn spawn(
    _config: Config,
    _recording: Option<PathBuf>,
    _commands: UnboundedReceiver<()>,  //  command
) -> JoinHandle<anyhow::Result<()>> {
    std::thread::spawn(|| Ok(()))
}
