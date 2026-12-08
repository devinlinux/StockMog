import datetime as dt
import glob
import os
import pickle
import socket
import sys
import threading
import time
import traceback

import numpy as np
import orjson

from . import live, trees
from .live import ET

SOCKET = "data/firmamentum.sock"
INVEST = 0.98  # share of equity put into the day's stock
AUCTION_FROM, AUCTION_UNTIL = dt.time(9, 20), dt.time(9, 27, 30)
QUOTE_EXIT = dt.time(9, 35, 5)  # shares that missed the auction go at the quote from this time
LATE_MINUTES = 20  # if this much after 9:50 then we don't do a trade
BUY_WAIT = 150  # seconds the buy waits for the morning auction
STATUS = {
    "idle": "waiting for the next session",
    "preparing": "loading history",
    "prepared": "watching the open",
    "deciding": "thinking",
    "subscribed": "placing the trade",
    "entered": "holding",
    "missed": "no trade today",
    "error": "error",
}

class Server:
    def __init__(self, path, fitted):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.reader = self.sock.makefile("rb", buffering=1 << 18)
        self.outbox = []
        self.fitted = fitted
        self.trees_path = None
        self.models = fitted[trees.MODEL_PATH][1]  # the boosted trees
        self.now = 0  # market time, nanoseconds
        self.lockstep = False
        self.account = None
        self.session = "closed"
        self.tradable = set()
        self.quotes = {}
        self.pending = {}  # orders sent and not finished
        self.n_orders = 0
        self.thoughts = []

        self.state = "idle"
        self.day = None
        self.today = None  # live
        self.worker = None  # thread preparing the day or making the decision
        self.result = None  # the decision thread's ranking (symbol, score, price)
        self.n_scored = 0
        self.ranking = []
        self.pick = None
        self.subscribed_at = 0
        self.exit_day = None  # the day whose morning exit has been started
        self.carry = {}  # shares held overnight that are being sold
        self.auction_orders = set()
        self.quote_exit_day = None
        self.sell_at = None  # when to sell at the quote after cancelling auction orders
        self.decided = None  # each ranked stock's score, model votes and inputs at 0950
        self.picture = {}  # the trees' view of that decision
        self.infer_ms = 0.0

    def send(self, message):
        self.outbox.append(orjson.dumps(message, option=orjson.OPT_SERIALIZE_NUMPY) + b"\n")

    def flush(self):
        if self.outbox:
            self.sock.sendall(b"".join(self.outbox))
            self.outbox = []

    def clock(self):
        return dt.datetime.fromtimestamp(self.now / 1e9, ET)

    def think(self, text):
        self.thoughts.append(text)
        print(f"{self.clock():%H:%M:%S} {text}" if self.now else text, flush=True)

    def order(self, sym, side, note, qty=None, dollars=None, at_open=False):
        self.n_orders += 1
        order_id = f"u-{self.n_orders}"
        message = dict(type="order", id=order_id, sym=sym, side=side, order_type="market")
        message.update(tif="opg" if at_open else "ioc", post_only=False, note=note, ref_t=self.now)

        if qty is not None:
            message["qty"] = qty

        if dollars is not None:
            message["notional"] = dollars

        self.pending[order_id] = sym
        self.send(message)
        return order_id

    def held(self):
        positions = self.account.get("positions", [])
        return [p for p in positions if p["sym"] in self.tradable and p["qty"] > 0]

    def run(self):
        last_second = None
        while line := self.reader.readline():
            message = orjson.loads(line)
            kind = message["type"]
            self.now = max(self.now, message.get("t", 0))

            if kind == "hello":
                self.on_hello(message)
                last_second = self.now // 10**9
                self.flush()
                continue

            if kind == "quote":
                self.quotes[message["sym"]] = message
            elif kind == "account":
                self.account = message
            elif kind == "clock":
                self.session = message.get("stock_session", self.session)
            elif kind == "order_update":
                self.on_order_update(message)

            second = self.now // 10**9
            if (kind == "tick_end" or not self.lockstep) and second != last_second:
                self.every_second()
                last_second = second
            if kind == "tick_end":
                self.send(dict(type="ack", seq=message["seq"]))
            self.flush()

    def on_hello(self, message):
        self.account = message["account"]
        self.lockstep = message.get("lockstep", False)
        self.tradable = {
            i["sym"]
            for i in message["instruments"]
            if i.get("tradable") and i.get("kind") in ("stock", "etf")
        }

        n = len(self.tradable)
        self.think(f"connected: {message['mode']} mode, {n} tradable stocks and funds")
        held = self.held()

        if held:
            self.state = "entered"
            self.pick = held[0]["sym"]
        if self.now > 0:
            self.start_day()

    def on_order_update(self, message):
        if message["status"] in ("filled", "canceled", "rejected"):
            self.pending.pop(message["id"], None)
        if message["status"] == "rejected":
            reason = message.get("reason", "")
            self.think(f"order {message['id']} {message['sym']} rejected: {reason}")

    def every_second(self):
        if self.now > 0:
            now = self.clock()
            if now.date() != self.day:
                self.start_day()
            self.morning_exit(now)

            if self.lockstep and self.state == "preparing":
                self.worker.join()  # a replay waits for the preparation
            if self.state == "prepared" and self.session == "open":
                self.maybe_decide(now)
            if self.state == "deciding" and self.result is not None:
                self.announce()
            if self.state == "subscribed":
                self.buy()
        self.report()

    def start_day(self):
        now = self.clock()
        self.day = now.date()

        if not self.tradable or now.weekday() >= 5:
            return
        if self.state not in ("preparing", "deciding", "subscribed"):
            self.state = "preparing"
            self.start_worker(self.prepare, int(now.strftime("%Y%m%d")))

    def start_worker(self, target, date):
        self.worker = threading.Thread(target=target, args=(date,), daemon=True)
        self.worker.start()

    def prepare(self, date):
        try:
            today = live.Today(date)
            if self.lockstep:
                self.pick_trees(date)
            if not (self.lockstep and today.recorded_share()):
                today.calibrate_share()
            self.today = today
            n = int(today.universe.sum())
            self.think(f"ready: {n} stocks in today's universe, decision at 09:50 ET")
            self.state = "prepared"
        except Exception as error:
            traceback.print_exc()
            self.state = "error"
            self.think(f"could not prepare the day: {type(error).__name__}")

    def pick_trees(self, date):
        earlier = [(through, path) for path, (through, _) in self.fitted.items() if through < date]
        path = max(earlier)[1] if earlier else trees.MODEL_PATH
        through, self.models = self.fitted[path]

        if path != self.trees_path:
            self.think(f"trading with the trees fitted through {through} ({os.path.basename(path)})")
        if through >= date:
            self.think(f"no trees were fitted before {date}: these have already seen this day")
        self.trees_path = path

    def fetch_bars(self, today, date):
        last_minute = (trees.SLOT + 1) * 5 - 1
        for _ in range(5):
            minutes = live.fetch_minutes(today.fetch_syms, date)
            with_bar = [(rows[:, 0] == last_minute).any() for rows in minutes.values()]
            before = [(rows[:, 0] == last_minute - 1).any() for rows in minutes.values()]

            if self.lockstep or sum(with_bar) >= 0.6 * sum(before):
                break
            time.sleep(2.0)

        self.think(f"minute bars in: {len(minutes)} stocks, {sum(with_bar)} with the 09:49 bar")
        return live.to_bars(minutes, today.syms)

    def draw(self, ranked):
        found, today = self.decided, self.today
        row = found["matrix"][self.pick]
        inputs, _ = trees.contributions(self.models, row)
        vol = today.ctx["dvol"][-1]

        self.picture = dict(
            scores=[score * 100 for _, score, _ in ranked],
            votes=[dict(sym=sym, values=found["votes"][sym] * 100) for sym, _, _ in ranked[:10]],
            contributions=[dict(name=name, value=value * 100) for name, value in inputs[:12]],
            growth=np.array(trees.growth(self.models, row)) * 100,
            field=[
                dict(sym=sym, x=float(vol[today.syms.index(sym)]) * 100, y=score * 100)
                for sym, score, _ in ranked
            ],
        )

    def maybe_decide(self, now):
        decision = dt.datetime.combine(now.date(), live.DECISION_TIME, ET) + dt.timedelta(seconds=3)
        if now >= decision + dt.timedelta(minutes=LATE_MINUTES):
            self.state = "missed"
            self.think("connected after the opening window: no trade today")
        elif now >= decision:
            self.state = "deciding"
            self.start_worker(self.decide, int(now.strftime("%Y%m%d")))
            if self.lockstep:
                self.worker.join()

    def decide(self, date):
        try:
            today = self.today
            bars = today.recorded_bars() if self.lockstep else None
            if bars is None:
                bars = self.fetch_bars(today, date)
            else:
                n = int(np.isfinite(bars["c"][trees.SLOT]).sum())
                self.think(f"opening bars read from the saved file: {n} stocks with the 09:45 bar")

            x, usable, price = today.row(bars)
            started = time.time()
            idx, matrix = trees.live_inputs(x, usable)
            votes = trees.votes(self.models, matrix)
            scores = votes.mean(0)

            self.infer_ms = (time.time() - started) * 1000
            self.n_scored = len(idx)

            best_first = np.argsort(-scores)

            self.result = [
                (today.syms[idx[i]], float(scores[i]), float(price[idx[i]])) for i in best_first
            ]
            syms = [today.syms[j] for j in idx]

            self.decided = dict(
                order=[sym for sym, _, _ in self.result],
                score=dict(zip(syms, map(float, scores))),
                votes=dict(zip(syms, votes.T)),
                matrix=dict(zip(syms, matrix)),
            )
        except Exception as error:
            traceback.print_exc()
            self.state = "error"
            self.think(f"decision failed: {type(error).__name__}: {str(error)[:80]}")

    def announce(self):
        ranked = [r for r in self.result if r[0] in self.tradable]
        self.result = None

        if not ranked:
            self.state = "missed"
            self.think("none of the ranked stocks can be traded in this session")
            return

        self.ranking = ranked[:10]
        self.pick = ranked[0][0]
        top = ", ".join(f"{sym} {score * 100:+.0f} bp" for sym, score, _ in ranked[:5])

        self.think(f"ranked {self.n_scored} stocks at 09:50: {top} expected to tomorrow's open")
        self.send(dict(type="subscribe", syms=[sym for sym, _, _ in ranked[:5]]))
        self.draw(ranked)
        self.subscribed_at = self.now
        self.state = "subscribed"

    def buy(self):
        waited = self.now - self.subscribed_at
        if self.pick not in self.quotes and waited <= 2e9:
            return

        waiting = [order_id for order_id in self.auction_orders if order_id in self.pending]
        if waiting and waited < BUY_WAIT * 1e9:
            return
        if waiting:
            for order_id in waiting:
                self.send(dict(type="cancel", id=order_id))
            self.sell_at = self.now + 10**9  # once the cancels are in
            self.think(
                "no opening price arrived: cancelling the auction order, selling at the quote"
            )
        self.auction_orders = set()

        account = self.account
        invested = 0.0 if waiting else sum(p["mkt_value"] for p in self.held())
        unsettled = sum(u["amount"] for u in account.get("cash_unsettled", []))
        cash = account["cash_settled"] + unsettled - account.get("cash_reserved", 0.0)

        # the sale proceeds are unsettled byt can buy stocks but then the stock's are locked until
        # the funds settle and then we can sell the next day at open
        budget = min(account["equity"] * INVEST - invested, cash * 0.995)
        if budget >= 1.0 and budget >= 0.05 * account["equity"]:
            note = "top-ranked at 09:50, held to tomorrow's open"
            self.order(self.pick, "buy", note, dollars=round(budget, 2))
            self.think(f"BUY {self.pick}: ${budget:,.0f}, hold to tomorrow's open")
        else:
            self.think("already invested: no new entry today")
        self.state = "entered"

    def morning_exit(self, now):
        today, clock = now.date(), now.time()
        if self.sell_at and self.now >= self.sell_at:
            self.sell_at = None
            self.sell_carry("no opening price")
        if self.exit_day == today:
            # at 0935 shared that miseed the auction or whose order was refused at the quote
            if self.quote_exit_day != today and self.session == "open" and clock >= QUOTE_EXIT:
                self.quote_exit_day = today
                self.sell_carry(
                    "not in the auction", skip={self.pending.get(o) for o in self.auction_orders}
                )
            return
        if self.session not in ("pre", "open") or clock < AUCTION_FROM:
            return

        held = self.held()
        self.exit_day = today
        if not held or clock >= live.DECISION_TIME:
            return  # nothing carried

        self.carry = {p["sym"]: p["qty"] for p in held}
        if self.session == "pre" and clock < AUCTION_UNTIL:
            note = "overnight hold: sell in the opening auction"
            for p in held:
                self.auction_orders.add(self.order(p["sym"], "sell", note, p["qty"], at_open=True))
            names = ", ".join(f"{p['sym']} ({p['upl']:+,.2f})" for p in held)
            self.think(f"SELL at the open: {names} into the opening auction")

    def sell_carry(self, why, skip=()):
        for p in self.held():
            sym = p["sym"]
            qty = min(self.carry.get(sym, 0.0), p["qty"] - p.get("locked_qty", 0.0))
            if sym not in skip and qty > 0:
                self.order(sym, "sell", f"overnight hold: {why}, sold at the quote", qty)
                self.think(f"SELL {sym}: {why}, sold at the quote")
                del self.carry[sym]

    def report(self):
        held = {p["sym"]: p for p in self.account.get("positions", []) if p["qty"] > 0}
        equity = max(self.account["equity"], 1e-9)
        top_score = max(self.ranking[0][1], 1e-9) if self.ranking else 1.0
        policy = {}
        for sym, score, _ in self.ranking:
            position = held.get(sym)
            taking = sym == self.pick and self.state == "subscribed"
            policy[sym] = dict(
                target=position["mkt_value"] / equity if position else 0.0,
                conviction=min(max(score / top_score, 0.0), 1.0),
                action="hold" if position else "take" if taking else "wait",
                value=score * 100,  # expected return against the field in basis points
            )
        thoughts, self.thoughts = self.thoughts, []
        telemetry = dict(type="telemetry", t=self.now, policy=policy, thoughts=thoughts)
        telemetry.update(self.picture)
        self.picture = {}
        self.send(telemetry)

        self.send(
            dict(
                type="heartbeat",
                t=self.now,
                name="ultrathink",
                version="3.0",
                infer_ms=self.infer_ms,
                decisions=self.n_orders,
                status=STATUS[self.state],
            )
        )

def main():
    path = sys.argv[1] if len(sys.argv) > 1 else SOCKET
    fitted = {}
    for saved in glob.glob(f"{os.path.dirname(trees.MODEL_PATH)}/*.pkl"):
        ensemble = pickle.load(open(saved, "rb"))
        fitted[saved] = (ensemble["trained_through"], ensemble["models"])

    while True:  # wait for firmamentum and reconnect on restart
        try:
            Server(path, fitted).run()
            print("firmamentum closed the connection", flush=True)
        except (ConnectionRefusedError, FileNotFoundError):
            pass
        time.sleep(1.0)

if __name__ == "__main__":
    main()
