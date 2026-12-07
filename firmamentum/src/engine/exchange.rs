//  imports
use std::collections::BTreeMap;
use serde::{ Deserialize, Serialize };
use crate::engine::clock;
use crate::state::{
    Account,
    Ns,
    Order,
    Position,
    Quote,
    Session,
    Side
};

//  the SEC fee on sale proceeds in $/1M
const SEC_FEE_PER_MILLION: f64 = 20.60;

//  opening auction orders are accepted until this long before the market open
const AUCTION_CUTOFF: Ns = 120 * 1000000000;

//  a market order waits this long for a price before it is rejected
const PRICE_WAIT: Ns = 10 * 1000000000;

//  a new order that has not been submitted yet
pub fn order(id: String, t: Ns, sym: String, side: Side, qty: f64, at_open: bool, note: &str) -> Order {
    Order { id, t, sym, side, qty, at_open, status: String::new(), fill_px: 0.0, note: note.into() }
}

#[derive(Default, Serialize, Deserialize)]
struct Holding {
    qty: f64,
    avg_px: f64,
    //  shared bought with unsettled cash (qty., and when they can be sold)
    locked: Vec<(f64, Ns)>,
}

impl Holding {
    fn locked_at(&self, t: Ns) -> f64 {
        //  adding zero turns the empty sum's negative zero into a plain zero
        self.locked.iter().filter(|(_, unlocks)| *unlocks > t).map(|(qty, _)| qty).sum::<f64>() + 0.0
    }
}

//  an accepted order waiting for its fill
#[derive(Serialize, Deserialize)]
struct Open {
    order: Order,
    dollars: Option<f64>,
    due: Ns,
}

//  the exchange and its one account, everything but the three settings is saved between sessions
#[derive(Default, Serialize, Deserialize)]
pub struct Exchange {
    #[serde(skip)]
    latency: Ns,
    #[serde(skip)]
    slippage: f64,
    #[serde(skip)]
    half_spread: f64,
    start_cash: f64,

    //  equity at the start of day as yyyymmdd in new york
    pub day_start_equity: f64,
    pub day: i32,
    settled: f64,
    unsettled: Vec<(f64, Ns)>,
    holdings: BTreeMap<String, Holding>,
    open: Vec<Open>,
}

impl Exchange {
    //  a fresh account or the one an earlier session saved, with this session's settings
    pub fn new(
        cash: f64,
        latency_ms: f64,
        slippage_bp: f64,
        half_spread_bp: f64,
        saved: Option<Self>,
    ) -> Self {
        let fresh = Self { start_cash: cash, day_start_equity: cash, settled: cash, ..Self::default() };
        let mut account = saved.unwrap_or(fresh);

        //  market orders on their way when the session stopped are gone but auction orders wait
        account.open.retain(|open| open.order.at_open);
        Self {
            latency: (latency_ms * 1e6) as Ns,
            slippage: slippage_bp / 1e4,
            half_spread: half_spread_bp / 1e4,
            ..account
        }
    }

    //  shares of a given symbol that may be sold at time t
    fn sellable(&self, sym: &str, t: Ns) -> f64 {
        let promised: f64 = self
            .open
            .iter()
            .filter(|o| o.order.sym == sym && o.order.side == Side::Sell)
            .map(|o| o.order.qty)
            .sum();
        self.holdings.get(sym).map_or(0.0, |h| (h.qty - h.locked_at(t) - promised).max(0.0))
    }

    //  accept or reject a new order
    pub fn submit(&mut self, mut order: Order, dollars: Option<f64>, now: Ns) -> Order {
        let sell = order.side == Side::Sell;
        let reject = if order.at_open {
            let open = clock::next_open(now);
            order.qty = order.qty.min(self.sellable(&order.sym, open));
            if !sell || order.qty <= 0.0 {
                Some("opening-auction orders sell shares the account holds")
            } else if clock::session(now) == Session::Open || open - now < AUCTION_CUTOFF {
                Some("too late for the opening auction")
            } else {
                None
            }
        } else if clock::session(now) != Session::Open {
            Some("market closed (regular session only)")
        } else if sell && order.qty > self.sellable(&order.sym, now) + 1e-9 {
            Some("shares not held, or locked until the cash that bought them settles")
        } else if !sell && dollars.unwrap_or(order.qty) <= 0.0 {
            Some("nothing to buy")
        } else {
            None
        };
        match reject {
            Some(reason) => (order.status, order.note) = ("rejected".into(), reason.into()),
            None => {
                order.status = "pending".into();
                self.open.push(Open { order: order.clone(), dollars, due: now + self.latency });
            }
        }
        order
    }

    pub fn cancel(&mut self, id: &str) -> Option<Order> {
        let i = self.open.iter().position(|o| o.order.id == id)?;
        let mut order = self.open.remove(i).order;
        order.status = "canceled".into();
        Some(order)
    }

    //  move time forward: settle cash, unlock shares and fill the market orders that are due
    pub fn advance(&mut self, now: Ns, quotes: &BTreeMap<String, Quote>) -> Vec<Order> {
        let arrived: f64 = self.unsettled.iter().filter(|(_, t)| *t <= now).map(|(amount, _)| amount).sum();
        self.settled += arrived;
        self.unsettled.retain(|(_, t)| *t > now);
        for holding in self.holdings.values_mut() {
            holding.locked.retain(|(_, unlocks)| *unlocks > now);
        }

        let mut done = Vec::new();
        let (due, waiting): (Vec<Open>, Vec<Open>) =
            std::mem::take(&mut self.open).into_iter().partition(|o| !o.order.at_open && o.due <= now);
        self.open = waiting;
        for mut o in due {
            match quotes.get(&o.order.sym).and_then(|q| self.market_price(q, o.order.side)) {
                Some(px) => done.push(self.fill(o, px, now)),
                None if now - o.due < PRICE_WAIT => self.open.push(o),
                None => {
                    (o.order.status, o.order.note) = ("rejected".into(), "no price for this stock".into());
                    done.push(o.order);
                }
            }
        }
        done
    }

    pub fn auction(&mut self, sym: &str, px: f64, now: Ns) -> Vec<Order> {
        let (hit, rest): (Vec<Open>, Vec<Open>) =
            std::mem::take(&mut self.open).into_iter().partition(|o| o.order.at_open && o.order.sym == sym);
        self.open = rest;
        hit.into_iter().map(|o| self.fill(o, px, now)).collect()
    }

    fn market_price(&self, q: &Quote, side: Side) -> Option<f64> {
        let sign = if side == Side::Buy { 1.0 } else { -1.0 };
        let quoted = if side == Side::Buy { q.ask } else { q.bid };
        let anchor = if q.bid > 0.0 && q.ask > q.bid { q.last.clamp(q.bid, q.ask) } else { q.last };
        let estimate = anchor * (1.0 + sign * self.half_spread);
        let px = match (quoted > 0.0, q.last > 0.0) {
            (true, true) if side == Side::Buy => quoted.min(estimate),
            (true, true) => quoted.max(estimate),
            (true, false) => quoted,
            (false, true) => estimate,
            (false, false) => return None,
        };
        Some(px * (1.0 + sign * self.slippage))
    }

    fn fill(&mut self, open: Open, px: f64, now: Ns) -> Order {
        let mut order = open.order;
        order.fill_px = px;
        order.status = "filled".into();
        if order.side == Side::Buy {
            let cash = self.settled + self.unsettled.iter().map(|(amount, _)| amount).sum::<f64>();
            let wanted = open.dollars.unwrap_or(order.qty * px);
            order.qty = (wanted.min(cash) / px * 1e6).floor() / 1e6;
            if order.qty <= 0.0 {
                (order.status, order.note) = ("rejected".into(), "insufficient cash".into());
                return order;
            }
            self.buy(&order.sym, order.qty, px, now);
        } else {
            let holding = self.holdings.entry(order.sym.clone()).or_default();
            order.qty = order.qty.min(holding.qty);
            holding.qty -= order.qty;
            if holding.qty < 1e-9 {
                self.holdings.remove(&order.sym);
            }
            let proceeds = order.qty * px;
            let fee = (proceeds * SEC_FEE_PER_MILLION / 1e6 * 100.0).ceil() / 100.0;
            self.unsettled.push((proceeds - fee, clock::settles(now)));
        }
        order
    }

    fn buy(&mut self, sym: &str, qty: f64, px: f64, now: Ns) {
        let cost = qty * px;
        let from_settled = cost.min(self.settled.max(0.0));
        self.settled -= from_settled;
        let (mut owed, mut unlocks) = (cost - from_settled, now);
        for (amount, settles) in &mut self.unsettled {
            let take = owed.min(*amount);
            if take > 0.0 {
                (*amount, owed, unlocks) = (*amount - take, owed - take, unlocks.max(*settles));
            }
        }
        self.unsettled.retain(|(amount, _)| *amount > 1e-9);
        let holding = self.holdings.entry(sym.to_string()).or_default();
        holding.avg_px = (holding.avg_px * holding.qty + cost) / (holding.qty + qty);
        holding.qty += qty;
        if unlocks > now {
            holding.locked.push((qty * (cost - from_settled) / cost, unlocks));
        }
    }

    //  the account as the console and model see it
    pub fn account(&self, quotes: &BTreeMap<String, Quote>, now: Ns) -> Account {
        let positions: Vec<Position> = self
            .holdings
            .iter()
            .map(|(sym, h)| {
                //  pull the last price inside the current quote so a stale bar cannot jump equity
                let mark = quotes.get(sym).map_or(0.0, |q| match q.bid > 0.0 && q.ask > q.bid {
                    true => q.last.clamp(q.bid, q.ask),
                    false => q.last,
                });
                let mark = if mark > 0.0 { mark } else { h.avg_px };
                Position {
                    sym: sym.clone(),
                    qty: h.qty,
                    avg_px: h.avg_px,
                    mkt_value: h.qty * mark,
                    unrealized: h.qty * (mark - h.avg_px),
                    locked_qty: h.locked_at(now),
                }
            })
            .collect();
        let cash = self.settled + self.unsettled.iter().map(|(amount, _)| amount).sum::<f64>();
        Account {
            equity: cash + positions.iter().map(|p| p.mkt_value).sum::<f64>(),
            start_cash: self.start_cash,
            day_start_equity: self.day_start_equity,
            cash_settled: self.settled,
            cash_unsettled: self.unsettled.clone(),
            positions,
        }
    }
}
