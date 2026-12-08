//  imports
use std::io::{ BufRead, BufReader };
use std::os::unix::net::UnixListener;
use std::process::{ Child, Command, Stdio };
use std::sync::mpsc::Sender;

use anyhow::{ Context, Result };
use serde_json::{ json, Value };

use super::Event;
use crate::state::{
    Account,
    Model,
    Ns,
    Order,
    Ranked,
    Side,
};

//  accept model connections on a given socket, each line is an event
pub fn listen(socket: &str, events: Sender<Event>) -> Result<()> {
    let _ = std::fs::remove_file(socket);
    let listener =
        UnixListener::bind(socket).with_context(|| format!("binding the model socket {socket}"))?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Ok(writer) = stream.try_clone() else { continue };
            let _ = events.send(Event::ModelConnected(writer));
            for line in BufReader::new(stream).lines().map_while(|line| line.ok()) {
                let _ = events.send(Event::ModelLine(line));
            }
            let _ = events.send(Event::ModelGone);
        }
    });
    Ok(())
}

//  starts the model process and sends its output to a log file
pub fn start(command: &str) -> Result<Option<Child>> {
    let mut words = command.split_whitespace();
    let Some(program) = words.next() else { return Ok(None) };
    let log = std::fs::File::create("data/model.log")?;
    let child = Command::new(program).args(words).stdout(log.try_clone()?).stderr(Stdio::from(log)).spawn();
    Ok(Some(child.with_context(|| format!("starting the model: {command}"))?))
}

pub fn hello(replay: bool, t: Ns, symbols: &[String], latency_ms: f64, account: &Account) -> Value {
    let instruments: Vec<Value> = symbols
        .iter()
        .map(|sym| {
            json!({"sym": sym, "venue": "iex", "kind": "stock", "tradable": true, "tick": 0.01, "step": 0.0,
                          "min_notional": 1.0, "fee_maker_bp": 0.0, "fee_taker_bp": 0.0})
        })
        .collect();
    json!({"type": "hello", "protocol": 1, "mode": if replay { "replay" } else { "live" }, "t": t, "lockstep": replay,
           "instruments": instruments, "latency_ms_crypto": 0.0, "latency_ms_stock": latency_ms,
           "account": account_message(account, t)})
}

pub fn account_message(account: &Account, t: Ns) -> Value {
    let unsettled: Vec<Value> = account
        .cash_unsettled
        .iter()
        .map(|(amount, settles)| json!({"amount": amount, "settles": settles}))
        .collect();
    let positions: Vec<Value> = account
        .positions
        .iter()
        .map(|p| {
            json!({"sym": p.sym, "qty": p.qty, "avg_px": p.avg_px, "locked_qty": p.locked_qty, "unlocks": 0,
                        "mkt_value": p.mkt_value, "upl": p.unrealized})
        })
        .collect();
    json!({"type": "account", "t": t, "equity": account.equity, "cash_settled": account.cash_settled,
           "cash_unsettled": unsettled, "cash_reserved": 0.0, "positions": positions,
           "day_start_equity": account.day_start_equity, "start_cash": account.start_cash, "fees_paid": 0.0})
}

pub fn order_update(order: &Order, t: Ns) -> Value {
    let filled = if order.status == "filled" { order.qty } else { 0.0 };
    let reason = if order.status == "rejected" { order.note.as_str() } else { "" };
    json!({"type": "order_update", "t": t, "id": order.id, "sym": order.sym, "status": order.status, "reason": reason,
           "fill_qty": filled, "fill_px": order.fill_px, "fee": 0.0, "cum_qty": filled, "leaves_qty": 0.0})
}

//  an order message from the model
pub fn order(message: &Value, t: Ns) -> (Order, Option<f64>) {
    let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
    let side = if message["side"] == "sell" { Side::Sell } else { Side::Buy };
    let qty = message["qty"].as_f64().unwrap_or(0.0);
    let order =
        super::exchange::order(text("id"), t, text("sym"), side, qty, message["tif"] == "opg", &text("note"));
    (order, message["notional"].as_f64())
}

pub fn heartbeat(model: &mut Model, message: &Value) {
    (model.status, model.infer_ms) = (text(&message["status"]), number(&message["infer_ms"]));
}

fn number(value: &Value) -> f32 {
    value.as_f64().unwrap_or(0.0) as f32
}

fn list<'a>(value: &'a Value) -> impl Iterator<Item = &'a Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn numbers(value: &Value) -> Vec<f32> {
    list(value).map(number).collect()
}

//  what each input added to a score in basis points
fn contributions(value: &Value) -> Vec<(String, f32)> {
    list(value).map(|c| (text(&c["name"]), number(&c["value"]))).collect()
}

//  telemetry messages, the parts a message leaves out keep their last value
pub fn telemetry(model: &mut Model, message: &Value, t: Ns) {
    model.thoughts.extend(list(&message["thoughts"]).map(|thought| (t, text(thought))));
    while model.thoughts.len() > 200 {
        model.thoughts.pop_front();
    }

    if let Some(policy) = message["policy"].as_object() {
        let ranked = |(sym, p): (&String, &Value)| Ranked {
            sym: sym.clone(),
            expected_bp: number(&p["value"]),
            conviction: number(&p["conviction"]),
            action: text(&p["action"]),
        };
        model.ranking = policy.iter().map(ranked).collect();
        model.ranking.sort_by(|a, b| b.expected_bp.total_cmp(&a.expected_bp));

        //  an empty ranking means a new day is being prepared so yesterday's views go with it
        if policy.is_empty() {
            (model.scores, model.votes, model.contributions) = Default::default();
            (model.growth, model.field) = Default::default();
        }
    }

    if message["scores"].is_array() {
        model.scores = numbers(&message["scores"]);
    }
    if message["votes"].is_array() {
        model.votes = list(&message["votes"]).map(|v| (text(&v["sym"]), numbers(&v["values"]))).collect();
    }
    if message["contributions"].is_array() {
        model.contributions = contributions(&message["contributions"]);
    }
    if message["growth"].is_array() {
        model.growth = list(&message["growth"]).map(numbers).collect();
    }
    if message["field"].is_array() {
        model.field =
            list(&message["field"]).map(|p| (text(&p["sym"]), number(&p["x"]), number(&p["y"]))).collect();
    }
}
