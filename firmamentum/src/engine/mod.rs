//  modules
mod clock;
mod exchange;
mod feed;
mod model;
mod replay;

//  imports
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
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
use crate::state::{Command, Mode, Ns, Order, Quote, Session, Shared, Side};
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
        let mut child = None;
        if mode != Mode::Standalone {
            model::listen(&config.socket, sender.clone())?;
            child = model::start(&config.model_command)?;
        }
        let mut engine = Engine::new(config, state, events)?;
        let result = match recording {
            Some(dir) => engine.replay(&dir),
            None => engine.live(sender),
        };
        if let Some(mut child) = child {
            let _ = child.kill();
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
    counted: u64,
    manual_orders: u32,

    quote_requests: Option<UnboundedSender<String>>,
    quit: bool,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct QuoteMessage {
    S: String,
    bp: f64,
    ap: f64,
    t: chrono::DateTime<chrono::Utc>,
}
#[derive(Deserialize)]
#[allow(non_snake_case)]
struct BarMessage {
    S: String,
    o: f64,
    c: f64,
    v: f64,
}
#[derive(Deserialize)]
#[allow(non_snake_case)]
struct AuctionMessage {
    S: String,
    p: f64,
}

fn quote<'a>(quotes: &'a mut BTreeMap<String, Quote>, sym: &str) -> &'a mut Quote {
    if !quotes.contains_key(sym) {
        quotes.insert(sym.to_string(), Quote::default());
    }
    quotes.get_mut(sym).expect("just inserted")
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
            counted: 0,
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
        let shared = self.state.clone();
        let mut state = shared.write();
        state.feed.messages += 1;
        match kind {
            "q" => {
                let Ok(m) = serde_json::from_str::<QuoteMessage>(body) else { return };
                let q = quote(&mut state.quotes, &m.S);
                (q.bid, q.ask) = (m.bp, m.ap);
                state.feed.lag_ms = (t - m.t.timestamp_nanos_opt().unwrap_or(t)) as f32 / 1e6;
                if self.watched.contains(&m.S) {
                    drop(state);
                    self.send(json!({"type": "quote", "t": t, "sym": m.S, "bid": m.bp, "bsz": 0.0, "ask": m.ap, "asz": 0.0}));
                }
            }
            "b" => {
                let Ok(m) = serde_json::from_str::<BarMessage>(body) else { return };
                let in_session = state.session == Session::Open;
                let q = quote(&mut state.quotes, &m.S);
                if q.open == 0.0 && in_session {
                    q.open = m.o;
                }
                (q.last, q.volume) = (m.c, q.volume + m.v);
                q.closes.push(m.c as f32);
            }
            "a" => {
                let Ok(m) = serde_json::from_str::<AuctionMessage>(body) else { return };
                quote(&mut state.quotes, &m.S).open = m.p;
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
            self.exchange.day_start_equity = self.exchange.account(&state.quotes, t).equity;
        }
        (state.session, state.next_open, state.next_close) =
            (clock::session(t), clock::next_open(t), clock::next_close(t));
        state.account = self.exchange.account(&state.quotes, t);
        state.feed.messages_per_sec = (state.feed.messages - self.counted) as f32;
        self.counted = state.feed.messages;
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
        let (t, account) = {
            let mut state = self.state.write();
            let t = state.now;
            let line = format!(
                "{:?} {} {:.4} @ {:.2} {} {}",
                order.side, order.sym, order.qty, order.fill_px, order.status, order.note
            );
            state.log.push_back((t, line));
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
        let order = self.exchange.submit(order, dollars, order_time(&self.state));
        self.report(order);
    }

    fn send(&mut self, message: Value) {
        let Some(stream) = &mut self.model else { return };
        if stream.write_all(format!("{message}\n").as_bytes()).is_err() {
            self.model = None;
        }
    }

    fn handle(&mut self, event: Event) {
        let now = order_time(&self.state);
        match event {
            Event::Market(t, kind, body) => self.on_market(t, &kind, &body),
            Event::ModelConnected(stream) => {
                (self.model, self.acked) = (Some(stream), self.slice);
                let replaying = self.state.read().mode == Mode::Replay;
                let account = self.state.read().account.clone();
                self.send(model::hello(replaying, now, &self.symbols, self.config.latency_ms, &account));
                self.state.write().model.connected = true;
            }
            Event::ModelGone => {
                self.model = None;
                self.state.write().model.connected = false;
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
            "telemetry" => model::telemetry(&mut self.state.write().model, message, now),
            "log" => {
                let text = message["msg"].as_str().unwrap_or_default().to_string();
                self.state.write().log.push_back((now, text));
            }
            _ => {}
        }
    }

    fn on_command(&mut self, command: Command, now: Ns) {
        self.manual_orders += 1;
        let manual = |sym: String, side, qty| Order {
            id: format!("manual-{}", self.manual_orders),
            t: now,
            sym,
            side,
            qty,
            at_open: false,
            status: String::new(),
            fill_px: 0.0,
            note: "placed by hand".into(),
        };
        match command {
            Command::Buy { sym, dollars } => {
                let order = manual(sym, Side::Buy, 0.0);
                self.submit(order, Some(dollars));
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
                let order = manual(sym, Side::Sell, held);
                self.submit(order, None);
            }
            Command::SetSpeed(speed) => (self.state.write().replay_speed, self.pace) = (speed, None),
            Command::TogglePause => {
                let mut state = self.state.write();
                state.paused = !state.paused;
            }
            Command::Quit => self.quit = true,
        }
    }
}

fn order_time(state: &Shared) -> Ns {
    state.read().now
}
