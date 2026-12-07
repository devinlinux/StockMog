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

def _nanmean(a, axis):
    present = ~np.isnan(a)
    return np.where(present, a, 0).sum(axis) / np.maximum(present.sum(axis), 1)


def _rolling(a, n, fn):
    out = np.full(a.shape, np.nan, np.float32)
    with np.errstate(all="ignore"):
        for d in range(n + 1, a.shape[0]):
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


def daily_context(day_open, day_close, dollars, n_bars):
    n_days, n_syms = day_close.shape
    prev_close = _shift_down(day_close)
    day_ret = np.log(day_close / prev_close)

    vol = np.full((n_days, n_syms), np.nan, np.float32)  # 20-day daily volatility
    liquidity = np.full((n_days, n_syms), np.nan, np.float32)  # 60-day median dollar volume
    bars_20d = np.zeros((n_days, n_syms), np.float32)

    for d in range(21, n_days):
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

    for d in range(21, n_days):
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
        ctx[f"on{n}"] = _rolling(overnight, n, np.nanmean)
        ctx[f"in{n}"] = _rolling(intraday, n, np.nanmean)

    ctx["on_sd"] = _rolling(overnight, 20, np.nanstd)
    ctx["in_sd"] = _rolling(intraday, 20, np.nanstd)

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
