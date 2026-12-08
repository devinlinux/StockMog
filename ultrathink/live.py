import datetime as dt
import json
import os
import threading
import time
from zoneinfo import ZoneInfo

import httpx
import numpy as np

from . import features
from .trees import SLOT

ET = ZoneInfo("America/New_York")
BARS_URL = "https://data.alpaca.markets/v2/stocks/bars"
OPEN_TIME = dt.time(9, 30)
DECISION_TIME = dt.time(9, 50)  # the close of bar SLOT
HISTORY_DAYS = 82  # prior trading days kept for the rolling statistics

SAVED_BARS = {}
SUMMARIES = {}

def alpaca_headers():
    lines = [line.strip() for line in open(".env") if "=" in line and not line.startswith("#")]
    env = dict(line.split("=", 1) for line in lines)
    return {
        "APCA-API-KEY-ID": env["ALPACA_KEY_ID"],
        "APCA-API-SECRET-KEY": env["ALPACA_SECRET_KEY"],
    }

class RateLimiter:
    def __init__(self, per_minute=170):
        self.gap = 60.0 / per_minute
        self.next = 0.0
        self.lock = threading.Lock()

    def wait(self):
        with self.lock:
            now = time.monotonic()
            turn = max(self.next, now)
            self.next = turn + self.gap
        if turn > now:
            time.sleep(turn - now)

LIMIT = RateLimiter()

def get_json(client, url, params):
    for attempt in range(40):
        LIMIT.wait()
        try:
            response = client.get(url, params=params)
        except httpx.HTTPError:
            time.sleep(2 + attempt)
            continue
        if response.status_code == 200:
            return response.json()
        time.sleep(2.5 if response.status_code == 429 else 1 + attempt)
    raise RuntimeError(f"request failed with status {response.status_code}")


def fetch_minutes(syms, date, until=DECISION_TIME):
    client = httpx.Client(timeout=20, headers=alpaca_headers())
    day = dt.date(date // 10000, date // 100 % 100, date % 100)
    start = dt.datetime.combine(day, OPEN_TIME, ET)
    end = dt.datetime.combine(day, until, ET) - dt.timedelta(seconds=1)
    rows = {}

    for i in range(0, len(syms), 400):
        params = dict(
            symbols=",".join(syms[i : i + 400]),
            timeframe="1Min",
            start=start.isoformat(),
            end=end.isoformat(),
            feed="iex",
            adjustment="all",
            limit=10000,
            sort="asc",
        )

        while True:
            page = get_json(client, BARS_URL, params)

            for sym, bars in (page.get("bars") or {}).items():
                for b in bars:
                    t = dt.datetime.fromisoformat(b["t"].replace("Z", "+00:00")).astimezone(ET)
                    minute = t.hour * 60 + t.minute - 570
                    row = (minute, b["o"], b["h"], b["l"], b["c"], b["v"], b.get("vw", b["c"]))
                    rows.setdefault(sym, []).append(row)

            if not page.get("next_page_token"):
                break
            params["page_token"] = page["next_page_token"]
    return {sym: np.array(v, dtype=np.float64) for sym, v in rows.items()}

def to_bars(minutes, syms):
    bars = {k: np.full((features.N_BARS, len(syms)), np.nan, np.float32) for k in features.FIELDS}

    for j, sym in enumerate(syms):
        rows = minutes.get(sym)
        if rows is None:
            continue
        bar_of_row = (rows[:, 0] // 5).astype(int)
        for k in range(features.N_BARS):
            x = rows[bar_of_row == k]
            if len(x) == 0:
                continue
            volume = x[:, 5].sum()
            bars["o"][k, j] = x[0, 1]
            bars["h"][k, j] = x[:, 2].max()
            bars["l"][k, j] = x[:, 3].min()
            bars["c"][k, j] = x[-1, 4]
            bars["v"][k, j] = volume
            bars["vw"][k, j] = (x[:, 6] * x[:, 5]).sum() / max(volume, 1e-9)
    return bars

def saved_bars(path):
    if path not in SAVED_BARS:
        with np.load(path) as saved:
            SAVED_BARS[path] = {k: saved[k] for k in (*features.FIELDS, "done")}
    return SAVED_BARS[path]

def summaries(panel, files, dates, past):
    days = range(past.start, past.stop)
    missing = [d for d in days if (panel, dates[d]) not in SUMMARIES]

    if missing:
        rows = slice(missing[0], missing[-1] + 1)
        whole = [np.asarray(files[k][rows], dtype=np.float32) for k in ("o", "c", "v")]
        for i, parts in enumerate(zip(*features.daily_summary(*whole))):
            SUMMARIES[(panel, dates[rows.start + i])] = parts

    for key in [key for key in SUMMARIES if key[0] == panel and key[1] < dates[past.start]]:
        del SUMMARIES[key]

    by_day = [SUMMARIES[(panel, dates[d])] for d in days]
    return tuple(np.stack(part) for part in zip(*by_day))

class Today:
    def __init__(self, date, panel=features.PANEL):
        self.date = date
        self.syms = json.load(open(f"{panel}/syms.json"))
        dates = np.load(f"{panel}/dates.npy")
        n = int(np.searchsorted(dates, date))  # days strictly before today
        past = slice(max(n - HISTORY_DAYS, 0), n)

        self.n, self.on_file = n, n < len(dates) and dates[n] == date
        self.saved_bars = f"{panel}/iex_open.npz"
        self.past_dates = dates[past]
        files = {k: np.load(f"{panel}/{k}.npy", mmap_mode="r") for k in features.FIELDS}
        self.first_bars = {
            k: np.asarray(a[past, : features.N_BARS], dtype=np.float32) for k, a in files.items()
        }

        # append for today
        self.summary = summaries(panel, files, dates, past)
        blank = np.full((1, len(self.syms)), np.nan, np.float32)
        rows = [np.concatenate([a, blank]) for a in self.summary]
        self.ctx = features.daily_context(*rows, first=len(rows[0]) - 1)
        no_volume = np.zeros((1, features.N_BARS, len(self.syms)), np.float32)
        self.avg_cum, self.avg_bar = features.volume_baseline(
            np.concatenate([self.first_bars["v"], no_volume])
        )

        self.universe = self.ctx["univ"][-1].copy()
        needed = self.universe.copy()

        for sym in ("SPY", "QQQ", "UVXY"):  # the market features need these three
            needed[self.syms.index(sym)] = True

        self.fetch_syms = [self.syms[j] for j in np.nonzero(needed)[0]]
        self.iex_share = np.ones(len(self.syms), np.float32)

    def calibrate_share(self, days=5):
        index = {sym: j for j, sym in enumerate(self.syms)}
        iex = np.zeros(len(self.syms))
        market = np.zeros(len(self.syms))

        for k in range(1, days + 1):
            minutes = fetch_minutes(self.fetch_syms, int(self.past_dates[-k]), dt.time(10, 10))
            for sym, rows in minutes.items():
                iex[index[sym]] += rows[:, 5].sum()
            market += np.nan_to_num(self.first_bars["v"][-k]).sum(0)
        self.share_from(iex, market)

    def recorded_share(self, days=5):
        if not os.path.exists(self.saved_bars) or self.n < days:
            return False

        saved = saved_bars(self.saved_bars)
        done = saved["done"][self.n - days : self.n]
        if not done.any():
            return False

        iex = np.nan_to_num(saved["v"][self.n - days : self.n][done]).sum((0, 1))
        market = np.nan_to_num(self.first_bars["v"][-days:][done]).sum((0, 1))
        self.share_from(iex, market)
        return True

    def share_from(self, iex, market):
        known = (iex > 0) & (market > 0)

        with np.errstate(all="ignore"):
            share = iex / market
        median = float(np.nanmedian(share[known]))

        self.iex_share = np.where(known, np.clip(share, median / 5, median * 5), median)
        self.iex_share = self.iex_share.astype(np.float32)

    def recorded_bars(self):
        if not self.on_file or not os.path.exists(self.saved_bars):
            return None

        saved = saved_bars(self.saved_bars)
        if not saved["done"][self.n]:
            return None
        return {k: saved[k][self.n].copy() for k in features.FIELDS}

    def row(self, bars):
        for a in bars.values():
            a[SLOT + 1 :] = np.nan  # nothing after the decision bar exists yet

        scaled = dict(bars, v=bars["v"] / self.iex_share[None, :])
        both = {k: np.concatenate([self.first_bars[k], scaled[k][None]]) for k in features.FIELDS}
        last_day = slice(-1, None)

        x, usable, _, close = features.compute(
            both, self.ctx, self.avg_cum, self.avg_bar, self.syms, days=last_day
        )

        return x[0, SLOT], usable[0, SLOT], close[0, SLOT]
