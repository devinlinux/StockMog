//  imports
use std::fs::File;
use std::io::{ BufRead, BufReader };
use std::path::{ Path, PathBuf };

use flate2::read::MultiGzDecoder;
use serde_json::value::RawValue;
use chrono::NaiveDateTime;
use anyhow::{Context, Result};

use crate::state::Ns;

//  the recording's files in tiem order
fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading the recording {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.to_string_lossy().ends_with(".jsonl.gz"))
        .collect();
    files.sort();
    anyhow::ensure!(!files.is_empty(), "no *.jsonl.gz files in {}", dir.display());
    Ok(files)
}

fn hour_start(path: &Path) -> Ns {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let hour =
        NaiveDateTime::parse_from_str(&format!("{}:00:00", &name[..13.min(name.len())]), "%Y-%m-%d_%H:%M:%S");
    hour.map_or(0, |t| t.and_utc().timestamp() * 1_000_000_000)
}

//  start and end of the recording
pub fn bounds(dir: &Path) -> Result<(Ns, Ns)> {
    let files = files(dir)?;
    Ok((hour_start(&files[0]), hour_start(&files[files.len() - 1]) + 3600 * 1_000_000_000))
}

//  feed every message to `each` in order until it returns false
pub fn play(dir: &Path, mut each: impl FnMut(Ns, &str, &str) -> bool) -> Result<()> {
    for path in files(dir)? {
        let reader = BufReader::with_capacity(1 << 18, MultiGzDecoder::new(File::open(&path)?));
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let Ok((t, _feed, kind, message)) = serde_json::from_str::<(Ns, &str, &str, &RawValue)>(&line)
            else {
                continue;
            };
            if !each(t, kind, message.get()) {
                return Ok(());
            }
        }
    }
    Ok(())
}
