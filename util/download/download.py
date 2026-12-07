import datetime as dt
import json
import os
import sys

import httpx
import numpy as np

from ultrathink import features, live

START = "2019-01-01"
PANEL = features.PANEL
IEX_FILE = f"{PANEL}/iex_open.npz"
NEWS_FILE = "data/news/unified.parquet"
SYMBOLS = os.path.join(os.path.dirname(__file__), "symbols.txt")

def pages(client, params):
    params = dict(params, feed="sip", adjustment="all", limit=10000, sort="asc")
    while True:
        page = live.get_json(client, live.BARS_URL, params)
        yield page.get("bars") or {}
        if not page.get("next_page_token"):
            return
        params["page_token"] = page["next_page_token"]

def five_minute_bars(client, syms, dates, start=START):
    day_starts = [dt.datetime.strptime(str(d), "%Y%m%d").replace(tzinfo=live.ET) for d in dates]
    opens = np.array([int(day.replace(hour=9, minute=30).timestamp()) for day in day_starts])
    shape = (len(dates), features.BARS_PER_DAY, len(syms))
    arrays = {k: np.full(shape, np.nan, np.float32) for k in features.FIELDS}

    for i in range(0, len(syms), 50):
        request = dict(symbols=",".join(syms[i : i + 50]), timeframe="5Min", start=start)

        for page in pages(client, request):
            for sym, bars in page.items():
                times = np.array([bar["t"][:19] for bar in bars], dtype="datetime64[s]")
                seconds = times.astype(np.int64)
                day = np.searchsorted(opens, seconds, side="right") - 1
                slot = (seconds - opens[day]) // 300
                regular = (day >= 0) & (slot >= 0) & (slot < features.BARS_PER_DAY)

                for k in features.FIELDS:
                    values = np.array([bar.get(k, bar["c"]) for bar in bars], dtype=np.float32)
                    arrays[k][day[regular], slot[regular], syms.index(sym)] = values[regular]
        print(f"  {min(i + 50, len(syms))}/{len(syms)} symbols", flush=True)
    return arrays

def panel():
    client = httpx.Client(timeout=60, headers=live.alpaca_headers())
    syms = open(SYMBOLS).read().split()
    calendar = pages(client, dict(symbols="SPY", timeframe="1Day", start=START))
    days = [bar["t"][:10] for page in calendar for bar in page.get("SPY", [])]
    dates = np.array([int(day.replace("-", "")) for day in days], dtype=np.int32)
    os.makedirs(PANEL, exist_ok=True)

    for k, array in five_minute_bars(client, syms, dates).items():
        np.save(f"{PANEL}/{k}.npy", array)

    np.save(f"{PANEL}/dates.npy", dates)
    json.dump(syms, open(f"{PANEL}/syms.json", "w"))
    print(f"panel: {len(syms)} symbols, {len(dates)} days")

def iex():
    syms = json.load(open(f"{PANEL}/syms.json"))
    dates = np.load(f"{PANEL}/dates.npy")
    whole_day = {k: np.load(f"{PANEL}/{k}.npy") for k in ("o", "c", "v")}
    summary = features.daily_summary(whole_day["o"], whole_day["c"], whole_day["v"])
    needed = features.daily_context(*summary)["univ"]

    for sym in ("SPY", "QQQ", "UVXY"):
        needed[:, syms.index(sym)] = True

    shape = (len(dates), features.N_BARS, len(syms))
    arrays = {k: np.full(shape, np.nan, np.float32) for k in features.FIELDS}
    done = np.zeros(len(dates), bool)

    if os.path.exists(IEX_FILE):
        saved = np.load(IEX_FILE)
        arrays = {k: saved[k].copy() for k in features.FIELDS}
        done = saved["done"].copy()
    todo = [d for d in range(len(dates) - 1, 20, -1) if not done[d]]  # newest first

    for n, d in enumerate(todo, 1):
        wanted = [syms[j] for j in np.nonzero(needed[d])[0]]
        minutes = live.fetch_minutes(wanted, int(dates[d]), until=dt.time(10, 10))

        for k, bars in live.to_bars(minutes, syms).items():
            arrays[k][d] = bars
        done[d] = True
        if n % 25 == 0 or n == len(todo):
            np.savez(IEX_FILE, done=done, **arrays)
            print(f"  {n}/{len(todo)} days, last {dates[d]}", flush=True)

def news():
    import polars as pl

    from ultrathink.news import UTC, fetch_headlines

    syms = json.load(open(f"{PANEL}/syms.json"))
    day = dt.datetime.fromisoformat(START).replace(tzinfo=UTC)
    rows = []

    while day < dt.datetime.now(UTC):
        rows += fetch_headlines(day, day + dt.timedelta(days=1), syms)
        day += dt.timedelta(days=1)
        if day.day == 1:
            print(f"  {day:%Y-%m}: {len(rows):,} headlines", flush=True)

    frame = pl.DataFrame(rows, schema=["t", "sym", "headline"], orient="row")
    known = pl.from_epoch("t", time_unit="ns").dt.replace_time_zone("UTC").dt.cast_time_unit("us")
    frame = frame.select(known.alias("known"), pl.lit(True).alias("exact"), "sym", "headline")
    frame = frame.sort("known").unique(
        subset=["sym", "headline"], keep="first", maintain_order=True
    )

    os.makedirs(os.path.dirname(NEWS_FILE), exist_ok=True)
    frame.write_parquet(NEWS_FILE)
    print(f"news: {len(frame):,} headlines")

if __name__ == "__main__":
    steps = {"panel": panel, "iex": iex, "news": news}
    if len(sys.argv) != 2 or sys.argv[1] not in steps:
        sys.exit(__doc__)
    steps[sys.argv[1]]()
