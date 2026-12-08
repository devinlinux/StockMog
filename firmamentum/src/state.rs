use std::collections::{ BTreeMap, VecDeque };
use std::sync::Arc;
use parking_lot::RwLock;
use serde::{ Deserialize, Serialize };

pub type Ns = i64;
pub type Shared = Arc<RwLock<State>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {

    //  live mode where the model is trading
    #[default]
    Live,

    //  live market with no model, you can still hand place orders
    Standalone,

    //  replaying a recorded session where the model trades
    Replay,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Session {
    #[default]
    Closed,
    Pre,
    Open,
    Post,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

//  the latest market data for one symbol
#[derive(Clone, Debug, Default)]
pub struct Quote {
    pub bid: f64,
    pub ask: f64,
    pub last: f64,
    pub open: f64,
    pub prev_close: f64,
    pub volume: f64,
    pub closes: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Position {
    pub sym: String,
    pub qty: f64,
    pub avg_px: f64,
    pub mkt_value: f64,
    pub unrealized: f64,
    pub locked_qty: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Account {
    pub equity: f64,
    pub start_cash: f64,
    pub day_start_equity: f64,
    pub cash_settled: f64,
    pub cash_unsettled: Vec<(f64, Ns)>,
    pub positions: Vec<Position>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Order {
    pub id: String,
    pub t: Ns,
    pub sym: String,
    pub side: Side,
    pub qty: f64,

    pub at_open: bool,

    //  pending, filled, canceled, or rejected
    pub status: String,
    pub fill_px: f64,
    pub note: String,
}

#[derive(Clone, Debug, Default)]
pub struct Ranked {

    //  the stock ticker symbol
    pub sym: String,
    //  expected return against the field
    pub expected_bp: f32,

    //  score from 0 to 1 relative to the top ranked stock
    pub conviction: f32,

    //  hold, take, or wait
    pub action: String,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub connected: bool,
    pub device: String,
    pub status: String,
    pub params: u64,
    pub infer_ms: f32,
    pub thoughts: VecDeque<(Ns, String)>,
    pub ranking: Vec<Ranked>,
    pub scores: Vec<f32>,
    pub votes: Vec<(String, Vec<f32>)>,
    pub contributions: Vec<(String, f32)>,
    pub growth: Vec<Vec<f32>>,
    pub field: Vec<(String, f32, f32)>,

    //  activations of the reasoning network
    pub layers: Vec<(String, Vec<f32>)>,

    //  attentoin weights
    pub attention: Vec<Vec<f32>>,
    pub attention_rows: Vec<String>,
    pub attention_cols: Vec<String>,
    pub latent: Vec<(String, f32, f32)>,
}

#[derive(Clone, Debug, Default)]
pub struct Feed {
    pub connected: bool,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub mode: Mode,
    pub now: Ns,
    pub session: Session,
    pub next_open: Ns,
    pub next_close: Ns,
    pub feed: Feed,
    pub account: Account,

    pub equity_curve: Vec<(Ns, f64)>,
    pub quotes: BTreeMap<String, Quote>,

    pub orders: Vec<Order>,
    pub model: Model,

    pub log: VecDeque<(Ns, String)>,

    pub replay_speed: f64,
    pub replay_progress: f32,
    pub paused: bool,

    pub finished: bool,
}

#[derive(Clone, Debug)]
pub enum Command {
    Buy {
        sym: String,
        dollars: f64,
    },
    Sell {
        sym: String,
    },
    SetSpeed(f64),
    TogglePause,
    Quit,
}
