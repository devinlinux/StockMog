//  imports
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;

use serde::Deserialize;
use serde_json::{json, Value};
use anyhow::{Context, Result};

use crate::engine::Event;
use crate::state::{
    Account,
    Model,
    Ns,
    Order,
    Ranked,
    Side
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
    let order = Order {
        id: text("id"),
        t,
        sym: text("sym"),
        side: if message["side"] == "sell" { Side::Sell } else { Side::Buy },
        qty: message["qty"].as_f64().unwrap_or(0.0),
        at_open: message["tif"] == "opg",
        status: String::new(),
        fill_px: 0.0,
        note: text("note"),
    };
    (order, message["notional"].as_f64())
}

pub fn heartbeat(model: &mut Model, message: &Value) {
    let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
    let number = |key: &str| message[key].as_f64().unwrap_or(0.0) as f32;
    (model.name, model.device, model.status) = (text("name"), text("device"), text("status"));
    model.params = message["params"].as_u64().unwrap_or(0);
    (model.infer_ms, model.gpu_util) = (number("infer_ms"), number("gpu_util"));
    (model.gpu_mem_mb, model.gpu_temp_c) = (number("gpu_mem_mb"), number("gpu_temp_c"));
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Telemetry {
    thoughts: Vec<String>,
    policy: BTreeMap<String, Policy>,
    activations: Vec<Layer>,
    attention: Option<Attention>,
    latent: Vec<Point>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Policy {
    conviction: f32,
    action: String,
    value: f32,
}

#[derive(Deserialize)]
struct Layer {
    name: String,
    values: Vec<f32>,
}

#[derive(Deserialize)]
struct Attention {
    rows: Vec<String>,
    cols: Vec<String>,
    w: Vec<Vec<f32>>,
}

#[derive(Deserialize)]
struct Point {
    sym: String,
    x: f32,
    y: f32,
}

pub fn telemetry(model: &mut Model, message: Value, t: Ns) {
    let Ok(tel) = serde_json::from_value::<Telemetry>(message) else { return };
    model.thoughts.extend(tel.thoughts.into_iter().map(|thought| (t, thought)));
    while model.thoughts.len() > 200 {
        model.thoughts.pop_front();
    }
    if !tel.policy.is_empty() {
        let ranked = |(sym, p): (String, Policy)| Ranked {
            sym,
            expected_bp: p.value,
            conviction: p.conviction,
            action: p.action,
        };
        model.ranking = tel.policy.into_iter().map(ranked).collect();
        model.ranking.sort_by(|a, b| b.expected_bp.total_cmp(&a.expected_bp));
    }
    if !tel.activations.is_empty() {
        model.layers = tel.activations.into_iter().map(|layer| (layer.name, layer.values)).collect();
    }
    if let Some(attention) = tel.attention {
        (model.attention, model.attention_rows, model.attention_cols) =
            (attention.w, attention.rows, attention.cols);
    }
    if !tel.latent.is_empty() {
        model.latent = tel.latent.into_iter().map(|p| (p.sym, p.x, p.y)).collect();
    }
}
