import json
import os

import numpy as np

PANEL = "data/panel"
FIELDS = ("o", "h", "l", "c", "v", "vw")

BARS_PER_DAY = 78  # 5-minute bars in a regular session
N_SLOTS = 7  # decision slots kept: 09:35, 09:40, ... 10:05
N_BARS = N_SLOTS + 1  # opening bars read from each day
UNIVERSE_SIZE = 330  # most liquid symbols of each day

FUNDS = {
    "SPY", "QQQ", "IWM", "TQQQ", "SQQQ", "SOXL", "SOXS", "SPXL", "SPXS",
    "TNA", "TZA", "UVXY", "NVDL", "TSLL", "LABU", "FAS", "TECL",
}

HISTORY = ("on5", "on20", "on60", "in5", "in20", "in60", "on_sd", "in_sd")

NAMES = [
    "gap", "ret_open", "ret_5m", "ret_10m", "ret_15m", "ret_30m", "ret_60m",
    "prev_day", "ret_5d", "ret_20d", "rvol_cum", "rvol_bar", "vwap_dist", "range_pos",
    "hi_dist", "lo_dist", "or_break", "rv_today", "vol_level", "bar_range",
    "SPY_gap", "SPY_ret_open", "SPY_ret_5m", "SPY_ret_15m", "SPY_ret_60m",
    "QQQ_gap", "QQQ_ret_open", "QQQ_ret_5m", "QQQ_ret_15m", "QQQ_ret_60m",
    "breadth", "mkt_ret_open", "dispersion", "vix_ret_open", "rel_ret_open",
    "time_of_day", "time_sq", *HISTORY, "on_sharpe", "log_price",
]

# the inputs in plain words for the TUI
LABELS = {
    "gap": "overnight gap", "ret_open": "move since the open", "ret_5m": "last 5 minutes",
    "ret_10m": "last 10 minutes", "ret_15m": "last 15 minutes", "ret_30m": "last 30 minutes",
    "ret_60m": "last 60 minutes", "prev_day": "yesterday's move", "ret_5d": "last 5 days",
    "ret_20d": "last 20 days", "rvol_cum": "volume so far against usual",
    "rvol_bar": "latest bar's volume against usual", "vwap_dist": "distance from average price",
    "range_pos": "place in today's range", "hi_dist": "distance below today's high",
    "lo_dist": "distance above today's low", "or_break": "break of the opening range",
    "rv_today": "choppiness this morning", "vol_level": "20-day volatility",
    "bar_range": "latest bar's range", "SPY_gap": "S&P 500 overnight gap",
    "SPY_ret_open": "S&P 500 since the open", "SPY_ret_5m": "S&P 500, last 5 minutes",
    "SPY_ret_15m": "S&P 500, last 15 minutes", "SPY_ret_60m": "S&P 500, last 60 minutes",
    "QQQ_gap": "Nasdaq 100 overnight gap", "QQQ_ret_open": "Nasdaq 100 since the open",
    "QQQ_ret_5m": "Nasdaq 100, last 5 minutes", "QQQ_ret_15m": "Nasdaq 100, last 15 minutes",
    "QQQ_ret_60m": "Nasdaq 100, last 60 minutes", "breadth": "share of stocks rising",
    "mkt_ret_open": "average stock since the open", "dispersion": "spread between stocks",
    "vix_ret_open": "volatility fund since the open", "rel_ret_open": "move against the market",
    "time_of_day": "time of day", "time_sq": "time of day (squared)",
    "on5": "overnight drift, 5 days", "on20": "overnight drift, 20 days",
    "on60": "overnight drift, 60 days", "in5": "session drift, 5 days",
    "in20": "session drift, 20 days", "in60": "session drift, 60 days",
    "on_sd": "overnight swings", "in_sd": "session swings",
    "on_sharpe": "steadiness of overnight gains", "log_price": "share price",
}

def _nanmean(a, axis):
    present = ~np.isnan(a)
    return np.where(present, a, 0).sum(axis) / np.maximum(present.sum(axis), 1)


def _rolling(a, n, fn, first=0):
    out = np.full(a.shape, np.nan, np.float32)
    with np.errstate(all="ignore"):
        for d in range(max(n + 1, first), a.shape[0]):
            window = a[d - n : d]
            enough = (~np.isnan(window)).sum(0) >= 0.8 * n
            out[d] = np.where(enough, fn(window, 0), np.nan)
    return out


def _shift_down(a):
    return np.concatenate([np.full_like(a[:1], np.nan), a[:-1]], 0)


def daily_summary(o, c, v):
    has = ~np.isnan(c)
    any_bar = has.any(1)
    first = np.argmax(has, axis=1)
    last = BARS_PER_DAY - 1 - np.argmax(has[:, ::-1, :], axis=1)

    def take(a, bar):
        return np.where(any_bar, np.take_along_axis(a, bar[:, None, :], 1)[:, 0, :], np.nan)

    dollars = np.where(any_bar, (np.nan_to_num(v) * np.nan_to_num(c)).sum(1), np.nan)

    return (
        take(o, first).astype(np.float32),
        take(c, last).astype(np.float32),
        dollars.astype(np.float32),
        has.sum(1).astype(np.float32),
    )


def daily_context(day_open, day_close, dollars, n_bars, first=21):
    n_days, n_syms = day_close.shape
    first = max(first, 21)
    prev_close = _shift_down(day_close)
    day_ret = np.log(day_close / prev_close)

    vol = np.full((n_days, n_syms), np.nan, np.float32)  # 20-day daily volatility
    liquidity = np.full((n_days, n_syms), np.nan, np.float32)  # 60-day median dollar volume
    bars_20d = np.zeros((n_days, n_syms), np.float32)

    for d in range(first, n_days):
        vol[d] = np.sqrt(_nanmean(day_ret[d - 20 : d] ** 2, 0))
        bars_20d[d] = np.nan_to_num(n_bars[d - 20 : d]).mean(0)
        window = dollars[max(d - 60, 0) : d]
        enough = (~np.isnan(window)).sum(0) >= 20
        with np.errstate(all="ignore"):
            liquidity[d] = np.where(enough, np.nanmedian(window, 0), np.nan)

    vol = np.clip(vol, 0.004, 0.25)

    ret_5d = np.full((n_days, n_syms), np.nan, np.float32)
    ret_20d = np.full((n_days, n_syms), np.nan, np.float32)
    ret_5d[6:] = np.log(day_close[5:-1] / day_close[:-6])
    ret_20d[21:] = np.log(day_close[20:-1] / day_close[:-21])

    eligible = (bars_20d >= 0.9 * BARS_PER_DAY) & (prev_close >= 5.0)
    eligible &= ~np.isnan(vol) & ~np.isnan(liquidity)
    universe = np.zeros((n_days, n_syms), bool)

    for d in range(first, n_days):
        candidates = np.nonzero(eligible[d])[0]
        top = candidates[np.argsort(-liquidity[d, candidates])[:UNIVERSE_SIZE]]
        universe[d, top] = True

    ctx = dict(
        prev_close=prev_close,
        dvol=vol,
        r5=ret_5d,
        r20=ret_20d,
        prev_day=_shift_down(day_ret),
        univ=universe,
    )

    # each stock's overnight and intraday return history
    with np.errstate(all="ignore"):
        overnight = np.log(day_open / prev_close)
        intraday = np.log(day_close / day_open)

    overnight[~np.isfinite(overnight) | (np.abs(overnight) > 0.5)] = np.nan
    intraday[~np.isfinite(intraday) | (np.abs(intraday) > 0.5)] = np.nan

    for n in (5, 20, 60):
        ctx[f"on{n}"] = _rolling(overnight, n, np.nanmean, first)
        ctx[f"in{n}"] = _rolling(intraday, n, np.nanmean, first)

    ctx["on_sd"] = _rolling(overnight, 20, np.nanstd, first)
    ctx["in_sd"] = _rolling(intraday, 20, np.nanstd, first)

    return ctx

def volume_baseline(volume):
    volume = np.nan_to_num(volume)
    cumulative = np.cumsum(volume, 1)
    avg_cum = np.full_like(cumulative, np.nan)
    avg_bar = np.full_like(volume, np.nan)

    for d in range(21, volume.shape[0]):
        avg_cum[d] = cumulative[d - 20 : d].mean(0)
        avg_bar[d] = volume[d - 20 : d].mean(0)

    return avg_cum, avg_bar

def compute(bars, ctx, avg_cum, avg_bar, syms, days=None):
    if days is not None:
        bars = {k: a[days] for k, a in bars.items()}
        ctx = {k: a[days] for k, a in ctx.items()}
        avg_cum, avg_bar = avg_cum[days], avg_bar[days]

    o, h, l, c, vw = (bars[k] for k in ("o", "h", "l", "c", "vw"))
    volume = np.nan_to_num(bars["v"])
    shape = c.shape
    n_bars = shape[1]

    has = ~np.isnan(c)
    traded = np.maximum.accumulate(has, 1)  # true from a symbol's first trade of the day
    first = np.argmax(has, axis=1)
    day_open = np.take_along_axis(o, first[:, None, :], 1)[:, 0, :]

    close = c.copy()
    for s in range(n_bars):
        previous = close[:, s - 1, :] if s > 0 else day_open
        close[:, s, :] = np.where(np.isnan(close[:, s, :]), previous, close[:, s, :])

    open_ = np.where(np.isnan(o), np.concatenate([day_open[:, None, :], close[:, :-1, :]], 1), o)
    high = np.where(np.isnan(h), close, h)
    low = np.where(np.isnan(l), close, l)

    def per_day(x):
        return np.broadcast_to(x[:, None, :], shape)

    def market_wide(x):
        return np.broadcast_to(x, shape)

    def clipped(x):
        return np.nan_to_num(np.clip(x, -10, 10), nan=0.0)

    vol, prev_close = ctx["dvol"], ctx["prev_close"]
    vol_5m = vol / np.sqrt(float(BARS_PER_DAY))  # volatility of one 5m bar
    f = {}

    with np.errstate(all="ignore"):
        log_close = np.log(close)
        log_open = np.log(per_day(day_open))

        # returns each day divided by the stock's own volatility
        f["gap"] = per_day(np.log(day_open / prev_close) / vol)
        ret_open = (log_close - log_open) / per_day(vol)
        f["ret_open"] = ret_open

        for k in (1, 2, 3, 6, 12):
            lagged = np.concatenate([log_open[:, :k], log_close[:, :-k]], 1)[:, :n_bars]
            f[f"ret_{5 * k}m"] = (log_close - lagged) / (per_day(vol_5m) * np.sqrt(k))

        f["prev_day"] = per_day(ctx["prev_day"] / vol)
        f["ret_5d"] = per_day(ctx["r5"] / (vol * np.sqrt(5)))
        f["ret_20d"] = per_day(ctx["r20"] / (vol * np.sqrt(20)))

        # volume against the same time of day over the last 20 days
        cum_volume = np.cumsum(volume, 1)
        f["rvol_cum"] = np.log((cum_volume + 1) / (avg_cum + 1))
        f["rvol_bar"] = np.log((volume + 1) / (avg_bar + 1))

        # position against today's average price and range
        dollars = np.cumsum(np.nan_to_num(vw) * volume, 1)
        vwap = np.where(cum_volume > 0, dollars / np.maximum(cum_volume, 1), close)
        f["vwap_dist"] = np.log(close / vwap) / per_day(vol)

        day_high = np.maximum.accumulate(high, 1)
        day_low = np.minimum.accumulate(low, 1)

        f["range_pos"] = (close - day_low) / np.maximum(day_high - day_low, 1e-6) - 0.5
        f["hi_dist"] = np.log(close / day_high) / per_day(vol)
        f["lo_dist"] = np.log(close / day_low) / per_day(vol)

        # break out of the first 15m range
        breakout = np.zeros(shape, np.float32)
        if n_bars > 3:
            range_high, range_low = per_day(day_high[:, 2, :]), per_day(day_low[:, 2, :])
            above = np.where(close > range_high, np.log(close / range_high), 0.0)
            breakout = np.where(close < range_low, np.log(close / range_low), above) / per_day(vol)
            breakout[:, :3] = 0
        f["or_break"] = breakout

        # today's realised voltatiliyt against the stock's normal
        bar_ret = np.diff(np.concatenate([log_open[:, :1], log_close], 1), axis=1)
        bars_so_far = np.arange(1, n_bars + 1)[None, :, None]
        realised = np.sqrt(np.cumsum(bar_ret**2, 1) / bars_so_far)
        f["rv_today"] = np.log(np.maximum(realised, 1e-5) / per_day(vol_5m))
        universe_vol = np.where(ctx["univ"], vol, np.nan)
        f["vol_level"] = per_day(np.log(vol / np.nanmedian(universe_vol, 1, keepdims=True)))
        f["bar_range"] = np.log(high / low) / per_day(vol_5m)

        # the two index funds
        for index in ("SPY", "QQQ"):
            j = syms.index(index)
            f[f"{index}_gap"] = market_wide(clipped(f["gap"][:, :, j : j + 1]))
            f[f"{index}_ret_open"] = market_wide(ret_open[:, :, j : j + 1])
            for name in ("ret_5m", "ret_15m", "ret_60m"):
                f[f"{index}_{name}"] = market_wide(clipped(f[name][:, :, j : j + 1]))

        # the stocks of today's universe that have traded
        is_stock = np.array([s not in FUNDS for s in syms])
        pool = per_day(ctx["univ"] & is_stock[None, :]) & traded
        raw_move = np.where(pool, log_close - log_open, np.nan)
        pool_move = np.where(pool, ret_open, np.nan)

        up = np.where(pool, (raw_move > 0).astype(np.float32), np.nan)
        f["breadth"] = market_wide(_nanmean(up, 2)[:, :, None] - 0.5)
        market = _nanmean(pool_move, 2)[:, :, None]

        f["mkt_ret_open"] = market_wide(market)
        f["dispersion"] = market_wide(np.nanstd(pool_move, 2)[:, :, None])
        f["vix_ret_open"] = market_wide(ret_open[:, :, syms.index("UVXY")][:, :, None])
        f["rel_ret_open"] = ret_open - market

        slot = np.arange(n_bars, dtype=np.float32)[None, :, None] / (BARS_PER_DAY - 1)
        f["time_of_day"] = market_wide(slot * 2 - 1)
        f["time_sq"] = market_wide((slot * 2 - 1) ** 2)

        for name in HISTORY:
            f[name] = per_day(ctx[name] * 100)
        f["on_sharpe"] = per_day(ctx["on20"] / (ctx["on_sd"] + 1e-4))
        f["log_price"] = per_day(np.log(prev_close))

        X = np.stack([clipped(f[name]).astype(np.float32) for name in NAMES], -1)
        sane_gap = np.abs(np.log(day_open / prev_close)) < 0.5
        usable = per_day(ctx["univ"] & sane_gap) & traded
    return X, usable, open_, close

def rolling_share(volume_iex, volume_all, days=5):
    iex = np.nan_to_num(volume_iex).sum(1)
    market = np.nan_to_num(volume_all).sum(1)
    share = np.full(iex.shape, np.nan, np.float32)

    for d in range(days, iex.shape[0]):
        num, den = iex[d - days : d].sum(0), market[d - days : d].sum(0)
        known = (num > 0) & (den > 0)

        with np.errstate(all="ignore"):
            ratio = num / den
        median = np.nanmedian(ratio[known]) if known.any() else 0.03
        share[d] = np.where(known, np.clip(ratio, median / 5, median * 5), median)
    return share

def build(source):
    out = f"{PANEL}/openfeat" + ("_iex" if source == "iex" else "")
    os.makedirs(out, exist_ok=True)
    syms = json.load(open(f"{PANEL}/syms.json"))
    dates = np.load(f"{PANEL}/dates.npy")
    panel = {k: np.load(f"{PANEL}/{k}.npy", mmap_mode="r") for k in FIELDS}

    day_open, day_close, dollars, n_bars = daily_summary(
        np.asarray(panel["o"]), np.asarray(panel["c"]), np.asarray(panel["v"])
    )
    ctx = daily_context(day_open, day_close, dollars, n_bars)
    market = {k: np.asarray(panel[k][:, :N_BARS], dtype=np.float32) for k in FIELDS}
    avg_cum, avg_bar = volume_baseline(market["v"])

    today, have_day = market, np.ones(len(dates), bool)
    if source == "iex":
        iex = np.load(f"{PANEL}/iex_open.npz")
        today = {k: iex[k].astype(np.float32) for k in FIELDS}
        have_day = iex["done"]
        today["v"] = today["v"] / rolling_share(today["v"], market["v"])[:, None, :]

    X, usable, _, _ = compute(today, ctx, avg_cum, avg_bar, syms)
    market_open = compute(market, ctx, avg_cum, avg_bar, syms)[2]

    # buy at the open of the bar and sell at tomorrow's open
    entry = np.concatenate([market_open[:, 1:], np.full_like(market_open[:, :1], np.nan)], 1)
    next_open = np.concatenate([day_open[1:], np.full_like(day_open[:1], np.nan)], 0)

    with np.errstate(all="ignore"):
        to_close = np.log(day_close)[:, None, :] - np.log(entry)
        to_next_open = (np.log(next_open)[:, None, :] - np.log(entry)).astype(np.float32)
    usable = usable[:, :N_SLOTS] & np.isfinite(to_close[:, :N_SLOTS]) & have_day[:, None, None]

    np.save(f"{out}/X.npy", X[:, :N_SLOTS].astype(np.float16))
    np.save(f"{out}/valid.npy", usable)
    np.save(f"{out}/y_next_open.npy", to_next_open[:, :N_SLOTS])
    np.save(f"{out}/dvol.npy", ctx["dvol"])
    meta = {"syms": syms, "features": NAMES, "dates": dates.tolist(), "source": source}
    json.dump(meta, open(f"{out}/meta.json", "w"))
    print(
        f"{source}: {X.shape[0]} days, {int(usable[21:, 3].sum(1).mean())} stocks usable at 09:50"
    )


if __name__ == "__main__":
    build("sip")
    build("iex")
