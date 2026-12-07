//  imports
use std::fs::{ File, OpenOptions };
use std::io::Write;
use std::path::{ Path, PathBuf };
use std::sync::{ mpsc::Sender, Arc, Mutex };
use std::time::{ Duration, SystemTime, UNIX_EPOCH };

use serde_json::{ json, value::RawValue, Value };
use anyhow::{ bail, Context, Result };
use flate2::{ write::GzEncoder, Compression };
use futures_util::{ SinkExt, StreamExt };

use tokio::sync::mpsc::{ unbounded_channel, UnboundedReceiver, UnboundedSender };
use tokio_tungstenite::tungstenite::Message;

use super::{ clock, Event };
use crate::state::{ Ns, Shared };

const STREAM: &str = "wss://stream.data.alpaca.markets/v2/iex";

//  free api allows for quoting 30 symbols at a time
const QUOTE_LIMIT: usize = 30;

pub fn now() -> Ns {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as Ns)
}

//  writes every message hourly to gzip files in the replay format
struct Recorder {
    dir: PathBuf,
    hour: Ns,
    minute: Ns,
    file: Option<GzEncoder<File>>,
}

impl Recorder {
    fn write(&mut self, t: Ns, kind: &str, body: &str) {
        let (hour, minute) = (t / 3_600_000_000_000, t / 60_000_000_000);
        if hour != self.hour || self.file.is_none() {
            let name = chrono::DateTime::from_timestamp(hour * 3600, 0)
                .unwrap_or_default()
                .format("%Y-%m-%d_%H.jsonl.gz");
            let file = OpenOptions::new().create(true).append(true).open(self.dir.join(name.to_string()));
            (self.hour, self.file) = (hour, file.ok().map(|f| GzEncoder::new(f, Compression::fast())));
        }
        let Some(file) = &mut self.file else { return };
        let _ = writeln!(file, "[{t},\"alpaca\",\"{kind}\",{body}]");
        if minute != self.minute {
            (self.minute, _) = (minute, file.flush());
        }
    }
}

#[derive(Clone)]
struct Sink {
    recorder: Arc<Mutex<Recorder>>,
    events: Sender<Event>,
}

impl Sink {
    fn push(&self, kind: &str, body: &str) {
        let t = now();
        self.recorder.lock().unwrap().write(t, kind, body);
        let _ = self.events.send(Event::Market(t, kind.into(), body.into()));
    }
}

//  read the alpaca key and secret from .env
fn keys() -> Result<(String, String)> {
    let env = std::fs::read_to_string(".env").context("reading .env for the Alpaca keys")?;
    let get = |name: &str| {
        let value = env.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
        value
            .map(|v| v.trim().trim_matches('"').to_string())
            .with_context(|| format!("{name} is missing in .env"))
    };
    Ok((get("ALPACA_KEY_ID")?, get("ALPACA_SECRET_KEY")?))
}
//  start the live feed
pub fn start(
    symbols: Vec<String>,
    record_dir: &str,
    state: Shared,
    events: Sender<Event>,
) -> Result<UnboundedSender<String>> {
    let (key, secret) = keys()?;
    let dir = Path::new(record_dir).join(format!("stocks_{}", clock::new_york(now()).format("%Y%m%d")));
    std::fs::create_dir_all(&dir)?;
    let sink =
        Sink { recorder: Arc::new(Mutex::new(Recorder { dir, hour: 0, minute: 0, file: None })), events };
    let watched = Arc::new(Mutex::new(vec!["SPY".to_string(), "QQQ".to_string()]));
    let (requests, mut inbox) = unbounded_channel();

    std::thread::spawn(move || {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
        runtime.block_on(async {
            loop {
                let ended = stream(&key, &secret, &symbols, &watched, &mut inbox, &sink, &state).await;
                let mut state = state.write();
                state.feed.connected = false;
                let now = state.now;
                state.log.push_back((now, format!("market feed: {ended:#}; reconnecting")));
                drop(state);
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    });
    Ok(requests)
}

async fn stream(
    key: &str,
    secret: &str,
    symbols: &[String],
    watched: &Mutex<Vec<String>>,
    inbox: &mut UnboundedReceiver<String>,
    sink: &Sink,
    state: &Shared,
) -> anyhow::Error {
    let session = async {
        let (mut socket, _) = tokio_tungstenite::connect_async(STREAM).await?;
        let text = |value: Value| Message::text(value.to_string());
        socket.send(text(json!({"action": "auth", "key": key, "secret": secret}))).await?;
        loop {
            tokio::select! {
                Some(sym) = inbox.recv() => {
                    let dropped = {
                        let mut watched = watched.lock().unwrap();
                        if watched.contains(&sym) {
                            continue;
                        }
                        watched.push(sym.clone());
                        (watched.len() > QUOTE_LIMIT).then(|| watched.remove(2))
                    };
                    if let Some(old) = dropped {
                        socket.send(text(json!({"action": "unsubscribe", "quotes": [old]}))).await?;
                    }
                    socket.send(text(json!({"action": "subscribe", "quotes": [sym]}))).await?;
                }
                frame = socket.next() => {
                    let Message::Text(frame) = frame.context("the stream closed")?? else { continue };
                    for item in serde_json::from_str::<Vec<&RawValue>>(&frame)? {
                        let head: Value = serde_json::from_str(item.get())?;
                        match head["T"].as_str().unwrap_or_default() {
                            kind @ ("q" | "b") => sink.push(kind, item.get()),
                            "success" if head["msg"] == "authenticated" => {
                                for chunk in symbols.chunks(200) {
                                    socket.send(text(json!({"action": "subscribe", "bars": chunk}))).await?;
                                }
                                let quotes = watched.lock().unwrap().clone();
                                socket.send(text(json!({"action": "subscribe", "quotes": quotes}))).await?;
                                state.write().feed.connected = true;
                            }
                            "error" => bail!("{}", head["msg"]),
                            _ => {}
                        }
                    }
                }
            }
        }
    };
    let result: Result<()> = session.await;
    result.expect_err("a session only ends with an error")
}
