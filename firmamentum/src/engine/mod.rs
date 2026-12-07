//  modules
mod clock;
mod exchange;
mod feed;
mod model;
mod replay;

//  imports
use std::collections::HashSet;
use std::fs::File;
use std::io::{ IsTerminal, Read, Seek, SeekFrom, Write };
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{ self, Receiver, Sender };
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use anyhow::{Context, Result};
use tokio::sync::mpsc::{ UnboundedReceiver, UnboundedSender };

use crate::config::Config;
use crate::state::{
    Command,
    Mode,
    Ns,
    Order,
    Quote,
    Review,
    Session,
    Shared,
    Side,
};
use exchange::Exchange;

const UNIVERSE: &str = "data/panel/syms.json";
const SECOND: Ns = 1000000000;

pub enum Event {
    Market(Ns, String, String),
    ModelConnected(UnixStream),
    ModelLine(String),
    ModelGone,
    Command(Command),
}

//  start the engine on its own thread
//  it returns when a replay ends or on a quit command
pub fn spawn(
    config: Config,
    mode: Mode,
    recording: Option<PathBuf>,
    state: Shared,
    mut commands: UnboundedReceiver<Command>,
) -> JoinHandle<Result<()>> {
    std::thread::spawn(move || {
        let (sender, events) = mpsc::channel();
        let from_console = sender.clone();
        std::thread::spawn(move || {
            while let Some(command) = commands.blocking_recv() {
                let _ = from_console.send(Event::Command(command));
            }
        });
        let mut engine = Engine::new(config, state, events)?;
        let mut child = None;
        if mode != Mode::Standalone {
            model::listen(&engine.config.socket, sender.clone())?;
            child = model::start(&engine.config.model_command)?;
        }
        let result = match recording {
            Some(dir) => engine.replay(&dir),
            None => engine.live(sender),
        };
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })
}

struct Engine {
    config: Config,
    state: Shared,
    events: Receiver<Event>,
    exchange: Exchange,
    symbols: Vec<String>,
    model: Option<UnixStream>,

    watched: HashSet<String>,

    slice_end: Ns,
    slice: u64,
    acked: u64,

    pace: Option<(Instant, Ns)>,

    second: Ns,
    day: i32,
    manual_orders: u32,

    quote_requests: Option<UnboundedSender<String>>,
    quit: bool,
}

//  a market message as alpaca sends it
#[derive(Deserialize, Default)]
#[serde(default)]
struct MarketMessage {
    S: String,
    bp: f64,
    ap: f64,
    o: f64,

    c: Value,
    v: f64,
    p: f64,

    t: chrono::DateTime<chrono::Utc>,
}

impl Engine {
    fn new(config: Config, state: Shared, events: Receiver<Event>) -> Result<Self> {
        let symbols: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(UNIVERSE).context(UNIVERSE)?)?;
        let exchange =
            Exchange::new(config.cash, config.latency_ms, config.slippage_bp, config.half_spread_bp);
        {
            let mut state = state.write();
            state.replay_speed = config.replay_speed;
            state.account = exchange.account(&state.quotes, 0);
        }
        Ok(Self {
            config,
            state,
            events,
            exchange,
            symbols,
            model: None,
            watched: HashSet::new(),
            slice_end: 0,
            slice: 0,
            acked: 0,
            pace: None,
            second: 0,
            day: 0,
            manual_orders: 0,
            quote_requests: None,
            quit: false,
        })
    }

    fn replay(&mut self, dir: &Path) -> Result<()> {
        while self.model.is_none() && !self.quit {
            self.wait_for_event();
        }
        let (start, end) = replay::bounds(dir)?;
        self.state.write().feed.connected = true;
        replay::play(dir, |t, kind, body| {
            self.close_slices_before(t);
            self.wait_for_playback_time(t);
            self.on_market(t, kind, body);
            self.state.write().replay_progress = ((t - start) as f64 / (end - start) as f64) as f32;
            !self.quit
        })?;
        self.close_slice();
        self.state.write().finished = true;

        //  stay while there is a TUI so the model can still answer reviews
        while !self.quit && std::io::stdout().is_terminal() {
            self.wait_for_event();
        }
        Ok(())
    }

    fn wait_for_event(&mut self) {
        if let Ok(event) = self.events.recv_timeout(Duration::from_millis(10)) {
            self.handle(event);
        }
    }

    fn close_slices_before(&mut self, t: Ns) {
        if self.slice_end == 0 {
            self.slice_end = (t / SECOND + 1) * SECOND;
        }
        while t >= self.slice_end && !self.quit {
            self.close_slice();
            let next = self.slice_end + SECOND;
            self.slice_end = if t - next > 5 * SECOND { t / SECOND * SECOND } else { next };
        }
    }

    //  end the current slice and wait until the model acknowledges it
    fn close_slice(&mut self) {
        self.advance(self.slice_end);
        self.slice += 1;
        self.send(json!({"type": "tick_end", "t": self.slice_end, "seq": self.slice}));
        while let Ok(event) = self.events.try_recv() {
            self.handle(event);
        }
        while self.acked < self.slice && self.model.is_some() && !self.quit {
            self.wait_for_event();
        }
    }

    //  hold a recorded message back until its time has come
    fn wait_for_playback_time(&mut self, t: Ns) {
        //  skip the night
        if t - self.state.read().now > 60 * SECOND {
            self.pace = None;
        }

        loop {
            let (speed, paused) = (self.state.read().replay_speed, self.state.read().paused);
            if !paused && speed <= 0.0 {
                return self.pace = None;
            }
            let (wall, market) = *self.pace.get_or_insert((Instant::now(), t));
            if !paused && wall.elapsed().as_nanos() as f64 * speed >= (t - market) as f64 {
                return;
            }
            self.wait_for_event();
            if paused || self.quit {
                self.pace = None;
            }
            if self.quit {
                return;
            }
        }
    }

    //  follow the live market until quit
    fn live(&mut self, events: Sender<Event>) -> Result<()> {
        let requests =
            feed::start(self.symbols.clone(), &self.config.record_dir, self.state.clone(), events)?;
        self.quote_requests = Some(requests);
        while !self.quit {
            self.wait_for_event();
            self.advance(feed::now());
        }
        Ok(())
    }

    fn watch(&mut self, sym: &str) {
        self.watched.insert(sym.to_string());
        if let Some(requests) = &self.quote_requests {
            let _ = requests.send(sym.to_string());
        }
    }

    fn on_market(&mut self, t: Ns, kind: &str, body: &str) {
        self.advance(t);
        let Ok(m) = serde_json::from_str::<MarketMessage>(body) else { return };
        let mut state = self.state.write();
        let in_session = state.session == Session::Open;
        let q = state.quotes.entry(m.S.clone()).or_default();

        match kind {
            "q" => {
                (q.bid, q.ask) = (m.bp, m.ap);
                drop(state);
                if self.watched.contains(&m.S) {
                    self.send(json!({"type": "quote", "t": t, "sym": m.S, "bid": m.bp, "bsz": 0.0, "ask": m.ap, "asz": 0.0}));
                }
            }
            "b" => {
                let close = m.c.as_f64().unwrap_or(q.last);
                if q.open == 0.0 && in_session {
                    q.open = m.o;
                }
                (q.last, q.volume) = (close, q.volume + m.v);
                q.closes.push(close as f32);
            }
            "a" => {
                q.open = m.p;
                drop(state);
                for order in self.exchange.auction(&m.S, m.p, t) {
                    self.report(order);
                }
            }
            _ => {}
        }
    }

    //  move market time to t with fills
    fn advance(&mut self, t: Ns) {
        let filled = {
            let mut state = self.state.write();
            state.now = t;
            self.exchange.advance(t, &state.quotes)
        };
        for order in filled {
            self.report(order);
        }
        if t / SECOND != self.second {
            self.second = t / SECOND;
            self.every_second(t);
        }
    }

    fn every_second(&mut self, t: Ns) {
        let shared = self.state.clone();
        let mut state = shared.write();
        let day = clock::new_york(t).format("%Y%m%d").to_string().parse().unwrap_or(0);
        if day != self.day {
            self.day = day;
            for q in state.quotes.values_mut() {
                *q = Quote { prev_close: q.last, last: q.last, bid: q.bid, ask: q.ask, ..Quote::default() };
            }

            for (sym, close) in self.symbols.iter().zip(previous_closes(day).unwrap_or_default()) {
                let q = state.quotes.entry(sym.clone()).or_default();
                if q.prev_close == 0.0 {
                    q.prev_close = close as f64;
                }
            }
            self.exchange.day_start_equity = self.exchange.account(&state.quotes, t).equity;
        }
        (state.session, state.next_open, state.next_close) =
            (clock::session(t), clock::next_open(t), clock::next_close(t));
        state.account = self.exchange.account(&state.quotes, t);
        if state.equity_curve.last().is_none_or(|(last, _)| t - last >= 60 * SECOND) {
            let equity = state.account.equity;
            state.equity_curve.push((t, equity));
        }
        let session = format!("{:?}", state.session).to_lowercase();
        let (next_open, next_close) = (state.next_open, state.next_close);
        let account = model::account_message(&state.account, t);
        drop(state);
        self.send(json!({"type": "clock", "t": t, "stock_session": session, "next_open": next_open, "next_close": next_close}));
        self.send(account);
    }

    fn report(&mut self, order: Order) {
        let Order { side, sym, qty, fill_px, status, note, .. } = &order;
        self.log(match status.as_str() {
            "filled" => format!("{side:?} {sym}: {qty:.4} shares filled at {fill_px:.2}"),
            _ => format!("{side:?} {sym}: order {status} ({note})"),
        });
        let (t, account) = {
            let mut state = self.state.write();
            let t = state.now;
            match state.orders.iter_mut().find(|o| o.id == order.id) {
                Some(known) => *known = order.clone(),
                None => state.orders.push(order.clone()),
            }
            state.account = self.exchange.account(&state.quotes, t);
            (t, model::account_message(&state.account, t))
        };
        self.send(model::order_update(&order, t));
        self.send(account);
    }

    fn submit(&mut self, order: Order, dollars: Option<f64>) {
        self.watch(&order.sym.clone());
        let order = self.exchange.submit(order, dollars, self.state.read().now);
        self.report(order);
    }

    //  add a line to the log which keeps the last 500
    fn log(&self, text: String) {
        let mut state = self.state.write();
        let now = state.now;
        state.log.push_back((now, text));
        if state.log.len() > 500 {
            state.log.pop_front();
        }
    }

    fn send(&mut self, message: Value) {
        let Some(stream) = &mut self.model else { return };
        if stream.write_all(format!("{message}\n").as_bytes()).is_err() {
            self.model = None;
        }
    }

    fn handle(&mut self, event: Event) {
        let now = self.state.read().now;
        match event {
            Event::Market(t, kind, body) => self.on_market(t, &kind, &body),
            Event::ModelConnected(stream) => {
                (self.model, self.acked) = (Some(stream), self.slice);
                let replaying = self.state.read().mode == Mode::Replay;
                let account = self.state.read().account.clone();
                self.send(model::hello(replaying, now, &self.symbols, self.config.latency_ms, &account));
                self.state.write().model.connected = true;
                self.log("model connected".into());
            }
            Event::ModelGone => {
                self.model = None;
                self.state.write().model.connected = false;
                self.log("model disconnected".into());
            }
            Event::ModelLine(line) => self.on_model_message(&line, now),
            Event::Command(command) => self.on_command(command, now),
        }
    }

    fn on_model_message(&mut self, line: &str, now: Ns) {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return };
        match message["type"].as_str().unwrap_or_default() {
            "ack" => self.acked = self.acked.max(message["seq"].as_u64().unwrap_or(0)),
            "order" => {
                let (order, dollars) = model::order(&message, now);
                self.submit(order, dollars);
            }
            "cancel" => {
                if let Some(order) = self.exchange.cancel(message["id"].as_str().unwrap_or_default()) {
                    self.report(order);
                }
            }
            "subscribe" => {
                for sym in message["syms"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    self.watch(sym);
                }
            }
            "heartbeat" => model::heartbeat(&mut self.state.write().model, &message),
            "telemetry" => model::telemetry(&mut self.state.write().model, &message, now),
            "review" => model::review(&mut self.state.write().review, &message),
            "log" => self.log(message["msg"].as_str().unwrap_or_default().to_string()),
            _ => {}
        }
    }

    fn on_command(&mut self, command: Command, now: Ns) {
        self.manual_orders += 1;
        let id = format!("manual-{}", self.manual_orders);
        match command {
            Command::Buy { sym, dollars } => {
                self.submit(
                    exchange::order(id, now, sym, Side::Buy, 0.0, false, "placed by hand"),
                    Some(dollars),
                );
            }
            Command::Sell { sym } => {
                let held = self
                    .state
                    .read()
                    .account
                    .positions
                    .iter()
                    .find(|p| p.sym == sym)
                    .map_or(0.0, |p| p.qty - p.locked_qty);
                self.submit(exchange::order(id, now, sym, Side::Sell, held, false, "placed by hand"), None);
            }
            Command::SetSpeed(speed) => (self.state.write().replay_speed, self.pace) = (speed, None),
            Command::TogglePause => {
                let mut state = self.state.write();
                state.paused = !state.paused;
            }
            Command::Review(sym) => {
                //  without a model the review is answered right away with the reason
                let error = if self.model.is_some() { "" } else { "no model connected" };
                let review = Review {
                    sym: sym.clone(),
                    ready: !error.is_empty(),
                    error: error.into(),
                    ..Review::default()
                };
                self.state.write().review = Some(review);
                self.send(json!({"type": "review", "t": now, "sym": sym}));
            }
            Command::Quit => self.quit = true,
        }
    }
}

//  the last close of every symbol before day
fn previous_closes(day: i32) -> Result<Vec<f32>> {

    fn open(path: &str) -> Result<(File, Vec<usize>)> {
        let (mut file, mut head) = (File::open(path)?, [0u8; 10]);
        file.read_exact(&mut head)?;
        let mut text = vec![0u8; u16::from_le_bytes([head[8], head[9]]) as usize];
        file.read_exact(&mut text)?;
        let text = String::from_utf8_lossy(&text);
        let shape = text
            .split("'shape': (")
            .nth(1)
            .and_then(|rest| rest.split(')').next())
            .context("numpy header")?;
        Ok((file, shape.split(',').filter_map(|n| n.trim().parse().ok()).collect()))
    }

    let (mut dates, mut bytes) = (open("data/panel/dates.npy")?.0, Vec::new());
    dates.read_to_end(&mut bytes)?;

    let days = bytes.chunks_exact(4).map(|b| i32::from_le_bytes(b.try_into().expect("four bytes")));
    let row = days.take_while(|d| *d < day).count().checked_sub(1).context("no earlier day in the panel")?;

    let (mut closes, shape) = open("data/panel/c.npy")?;
    let (bars, symbols) = (shape[1], shape[2]);

    closes.seek(SeekFrom::Current((row * bars * symbols * 4) as i64))?;
    let mut bytes = vec![0u8; bars * symbols * 4];
    closes.read_exact(&mut bytes)?;

    let price = |bar: usize, sym: usize| {
        let at = (bar * symbols + sym) * 4;
        f32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    };

    //  a symbol's close is the last bar of the day with a trade
    Ok((0..symbols)
        .map(|sym| (0..bars).rev().map(|bar| price(bar, sym)).find(|px| px.is_finite()).unwrap_or(0.0))
        .collect())
}
