import datetime as dt
import pickle
import socket
import subprocess
import sys
import threading
import time

import numpy as np
import orjson

from . import trees
from .live import ET

SOCKET = "data/firmamentum.sock"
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
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.reader = self.sock.makefile("rb", buffering=1 << 18)
        self.models = pickle.load(open(trees.MODEL_PATH, "rb"))["models"]
        self.now = 0  # market time, nanoseconds
        self.lockstep = False
        self.account = None
        self.session = "closed"
        self.tradable = set()
        self.quotes = {}
        self.pending = {}  # orders sent and not finished
        self.n_orders = 0
        self.thoughts = []
        self.gpu = dict(util=0.0, mem=0.0, temp=0.0)

        self.state = "idle"
        self.ranking = []
        self.pick = None
        threading.Thread(target=self.poll_gpu, daemon=True).start()

    def send(self, message):
        self.sock.sendall(orjson.dumps(message, option=orjson.OPT_SERIALIZE_NUMPY) + b"\n")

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

    def poll_gpu(self):
        query = "--query-gpu=utilization.gpu,memory.used,temperature.gpu"
        command = ["nvidia-smi", query, "--format=csv,noheader,nounits"]
        while True:
            try:
                out = subprocess.run(command, capture_output=True, text=True, timeout=5).stdout
                util, mem, temp = (float(x) for x in out.strip().split(","))
                self.gpu = dict(util=util, mem=mem, temp=temp)
            except Exception:
                pass  # no nvidia gpu on this machine
            time.sleep(3)

    def run(self):
        last_second = None
        while line := self.reader.readline():
            message = orjson.loads(line)
            kind = message["type"]
            self.now = max(self.now, message.get("t", 0))

            if kind == "hello":
                self.on_hello(message)
                last_second = self.now // 10**9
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

    def on_order_update(self, message):
        if message["status"] in ("filled", "canceled", "rejected"):
            self.pending.pop(message["id"], None)
        if message["status"] == "rejected":
            reason = message.get("reason", "")
            self.think(f"order {message['id']} {message['sym']} rejected: {reason}")

    def every_second(self):
        self.report()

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
                conviction=float(np.clip(score / top_score, 0, 1)),
                action="hold" if position else "take" if taking else "wait",
                value=score * 100,  # expected return against the field in basis points
            )
        thoughts, self.thoughts = self.thoughts, []
        telemetry = dict(type="telemetry", t=self.now, policy=policy, thoughts=thoughts)
        self.send(telemetry)

        self.send(
            dict(
                type="heartbeat",
                t=self.now,
                name="ultrathink",
                version="3.0",
                device="cpu",
                decisions=self.n_orders,
                gpu_util=self.gpu["util"] / 100.0,
                gpu_mem_mb=self.gpu["mem"],
                gpu_temp_c=self.gpu["temp"],
                status=STATUS[self.state],
            )
        )

def main():
    path = sys.argv[1] if len(sys.argv) > 1 else SOCKET
    while True:  # wait for firmamentum and reconnect on restart
        try:
            Server(path).run()
            print("firmamentum closed the connection", flush=True)
        except (ConnectionRefusedError, FileNotFoundError):
            pass
        time.sleep(1.0)

if __name__ == "__main__":
    main()
