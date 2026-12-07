//  imports
use std::collections::HashSet;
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
use crate::state::{ Ns, Session, Shared };

const STREAM: &str = "wss://stream.data.alpaca.markets/v2/iex";
const AUCTIONS: &str = "https://data.alpaca.markets/v2/stocks/auctions";

//  free AP ireleases auction prices 15 minutes late :(
const AUCTION_DELAY: Ns = 905 * 1000000000;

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

    let poller = (key.clone(), secret.clone(), watched.clone(), sink.clone());
    std::thread::spawn(move || opening_prices(&poller.0, &poller.1, &poller.2, &poller.3));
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

//  ask for the official opening price of every watched symbol once the free api releases it
fn opening_prices(key: &str, secret: &str, watched: &Mutex<Vec<String>>, sink: &Sink) {
    let mut done: HashSet<(Ns, String)> = HashSet::new();
    loop {
        std::thread::sleep(Duration::from_secs(20));
        let (t, open) = (now(), clock::open_today(now()));
        if clock::session(t) != Session::Open || t < open + AUCTION_DELAY {
            continue;
        }
        let wanted: Vec<String> = watched
            .lock()
            .unwrap()
            .iter()
            .filter(|sym| !done.contains(&(open, sym.to_string())))
            .cloned()
            .collect();
        let rfc3339 =
            |t: Ns| chrono::DateTime::from_timestamp_nanos(t).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let (start, end) = (rfc3339(open - 60_000_000_000), rfc3339(t - AUCTION_DELAY));
        let url = format!("{AUCTIONS}?symbols={}&start={start}&end={end}&limit=1000", wanted.join(","));
        let request = ureq::get(&url).set("APCA-API-KEY-ID", key).set("APCA-API-SECRET-KEY", secret);
        let Some(body) = request.call().ok().and_then(|response| response.into_json::<Value>().ok()) else {
            continue;
        };
        for sym in wanted {
            if let Some((px, size)) = opening_cross(&body["auctions"][&sym]) {
                sink.push("a", &json!({"T": "a", "S": sym, "p": px, "s": size}).to_string());
                done.insert((open, sym));
            }
        }
    }
}

//  the opening cross among the symbol's auction
fn opening_cross(days: &Value) -> Option<(f64, f64)> {
    let prints: Vec<&Value> =
        days.as_array()?.iter().filter_map(|day| day["o"].as_array()).flatten().collect();
    ["O", "Q"].iter().find_map(|flag| {
        let flagged = prints.iter().filter(|print| print["c"] == *flag);
        let sized = flagged.filter_map(|print| Some((print["p"].as_f64()?, print["s"].as_f64()?)));
        sized.filter(|(px, _)| *px > 0.0).max_by(|a, b| a.1.total_cmp(&b.1))
    })
}
