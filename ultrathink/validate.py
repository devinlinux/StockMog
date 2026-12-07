import json
import numpy as np

from . import trees

LAST_DAY = 20260630
COST = 8e-4
SEEDS = 12
RESULTS = "data/models/validation.json"

# division of the data for training and validation
PERIODS = [
    ("2022", 20220101, 20221231),
    ("2023", 20230101, 20231231),
    ("2024", 20240101, 20241231),
    ("2025", 20250101, 20251231),
    ("gate", 20260101, LAST_DAY),
]

def trade_period(datasets, name, first, last):
    if last > LAST_DAY:
        raise ValueError("the sealed test period stays closed")

    iex = datasets[0]
    train = np.nonzero((iex.dates >= trees.FIRST_DAY) & (iex.dates < first))[0]
    models = trees.fit(datasets, train, range(SEEDS))
    rows = []

    for d in np.nonzero((iex.dates >= first) & (iex.dates <= last))[0]:
        idx = np.nonzero(iex.ok[d])[0]
        row = dict(date=int(iex.dates[d]), period=name, sym=None, ret=0.0, field=0.0)
        if len(idx) >= 30:
            scores = trees.predict(models, iex.x[d, idx])
            returns = np.expm1(iex.ret[d, idx])
            wild = iex.vol[d, idx] >= np.quantile(iex.vol[d, idx], 0.8)  # most volatile 20%
            best = int(np.argmax(scores))
            row.update(
                sym=iex.syms[idx[best]],
                ret=float(returns[best] - COST),
                field=float(returns.mean()),

                # the best ranked stock inside and outside the most volatile 20%
                ret_wild=float(returns[wild][np.argmax(scores[wild])] - COST),
                ret_calm=float(returns[~wild][np.argmax(scores[~wild])] - COST),
            )
        rows.append(row)
    return rows


def summary(rows):
    r = np.array([row["ret"] for row in rows])
    equity = np.cumprod(1 + 0.98 * r)
    drop = (equity / np.maximum.accumulate(equity) - 1).min()

    return (
        f"{len(r)} days, mean {r.mean() * 100:+.3f}% a day (se {r.std() / len(r) ** 0.5 * 100:.3f}), "
        f"up on {np.mean(r > 0) * 100:.0f}% of days, worst day {r.min() * 100:+.1f}%, "
        f"deepest drop {drop * 100:.0f}%"
    )

def main():
    datasets = [trees.Dataset("iex"), trees.Dataset("sip")]
    rows = []
    for name, first, last in PERIODS:
        period = trade_period(datasets, name, first, last)
        print(f"{name}: {summary(period)}", flush=True)
        rows += period
    print("walk-forward 2022-2025:", summary([r for r in rows if r["period"] != "gate"]))
    json.dump(rows, open(RESULTS, "w"))

if __name__ == "__main__":
    main()
