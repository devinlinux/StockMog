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

    //  activations of the reasoning network
    pub layers: Vec<(String, Vec<f32>)>,

    //  attentoin weights
    pub attention: Vec<Vec<f32>>,
    pub attention_rows: Vec<String>,
    pub attention_cols: Vec<String>,
    pub latent: Vec<(String, f32, f32)>,
}

//  the models' view of one stock for the review tab
#[derive(Clone, Debug, Default)]
pub struct Review {
    pub sym: String,

    //  false while waiting on the answer
    pub ready: bool,

    //  why there is no review, empty when there is one
    pub error: String,

    //  the trees' rank where 0 is not ranked yet, how many were ranked, and the expected return
    pub tree_rank: u32,
    pub ranked: u32,
    pub expected_bp: f32,

    //  the reasoner's rank after each step and its chance of a loss
    pub reasoner_ranks: Vec<u32>,
    pub loss_risk: f32,

    //  what the reasoner read as shares that sum to 1
    pub evidence: Vec<(String, f32)>,

    //  news tone from -1 to 1 and headline counts over the past week and four weeks
    pub tone_week: f32,
    pub headlines_week: u32,
    pub tone_month: f32,
    pub headlines_month: u32,

    //  average tone per day, oldest first
    pub tone_by_day: Vec<f32>,

    //  (time, tone, text) for the newest headlines first
    pub headlines: Vec<(Ns, f32, String)>,

    //  other numbers the models use, already formatted
    pub facts: Vec<(String, String)>,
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
    pub review: Option<Review>,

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
    Review(String),
    SetSpeed(f64),
    TogglePause,
    Quit,
}
