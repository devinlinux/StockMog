import json
import os
import pickle

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

from ultrathink import features, trees, validate

OUT = "data/figures"
BLUE, ORANGE, GREY = "#257de0", "#f47230", "#666666"

def save(fig, ax, name, title):
    ax.set_title(title, loc="left", fontsize=11)
    ax.spines[["top", "right"]].set_visible(False)
    ax.grid(axis="y", color="#e5e5e5", linewidth=0.6)
    ax.set_axisbelow(True)
    fig.savefig(f"{OUT}/{name}.png", dpi=160, bbox_inches="tight")
    plt.close(fig)

def mean_and_error(returns):
    returns = np.asarray(returns)
    return returns.mean() * 100, returns.std() / len(returns) ** 0.5 * 100

def equity(rows):
    growth = np.cumprod([1 + 0.98 * row["ret"] for row in rows])
    first_gate = next(i for i, row in enumerate(rows) if row["period"] == "gate")
    fig, ax = plt.subplots(figsize=(8, 3.6))
    ax.plot(growth, color=BLUE, linewidth=2)
    ax.axvspan(first_gate, len(rows), color="#f2f2f2")
    ax.text(first_gate, growth.max(), " gate: 2026 first half", color=GREY, fontsize=8, va="top")
    ax.set_yscale("log")
    ax.set_xlabel("trading days since January 2022")
    ax.set_ylabel("value of $1 (log scale)")
    save(fig, ax, "equity", "One stock a day, bought at 09:50 and sold at the next open")

def by_period(rows):
    names = [name for name, _, _ in validate.PERIODS]
    stats = [mean_and_error([r["ret"] for r in rows if r["period"] == name]) for name in names]
    fig, ax = plt.subplots(figsize=(6, 3.6))
    ax.bar(names, [m for m, _ in stats], yerr=[e for _, e in stats], color=BLUE, width=0.55)
    ax.axhline(1.0, color=GREY, linewidth=1, linestyle="--")
    ax.text(len(names) - 0.6, 1.02, "goal: 1% a day", color=GREY, fontsize=8, ha="right")
    ax.axhline(0, color="#191919", linewidth=0.8)
    ax.set_ylabel("mean return a day, %")
    save(fig, ax, "by_period", "Mean daily return in each test period (bars: one standard error)")

def distribution(rows, data):
    picks = np.array([row["ret"] for row in rows]) * 100
    days = np.isin(data.dates, [row["date"] for row in rows])
    field = np.expm1(data.ret[days][data.ok[days]]) * 100
    bins = np.linspace(-15, 15, 61)
    fig, ax = plt.subplots(figsize=(7, 3.6))
    ax.hist(field, bins, density=True, color="#cfcfcf", label="every stock in the universe")
    ax.hist(picks, bins, density=True, histtype="step", color=BLUE, linewidth=2, label="the pick")
    ax.axvline(picks.mean(), color=BLUE, linewidth=1, linestyle="--")
    ax.set_xlabel("return from 09:50 to the next open, %")
    ax.set_yticks([])
    ax.legend(frameon=False, fontsize=8)
    title = f"The pick averages {picks.mean():+.2f}% a day with a {picks.std():.1f}% daily swing"
    save(fig, ax, "distribution", title)

def two_groups(rows, name, title, labels, split):
    fig, ax = plt.subplots(figsize=(6, 3.6))
    for k, (label, colour) in enumerate(zip(labels, (BLUE, ORANGE))):
        for x, period in enumerate(("walk-forward", "gate")):
            chosen = [r for r in rows if r["sym"] and (r["period"] == "gate") == (period == "gate")]
            mean, error = mean_and_error(split(chosen, k))
            position = x + (k - 0.5) * 0.36
            ax.bar(position, mean, 0.32, yerr=error, color=colour, label=label if x == 0 else None)
            ax.text(position - 0.02, mean, f"{mean:+.2f}", ha="right", va="bottom", fontsize=8)
    ax.set_xticks([0, 1], ["walk-forward 2022-2025", "gate 2026"])
    ax.axhline(0, color="#191919", linewidth=0.8)
    ax.set_ylabel("mean return a day, %")
    ax.legend(frameon=False, fontsize=8)
    save(fig, ax, name, title)

def exposure(rows):
    returns = np.array([row["ret"] for row in rows if row["period"] != "gate"])
    scale = np.linspace(0.25, 2.25, 41)
    average = [returns.mean() * s * 100 for s in scale]
    compound = [np.log1p(np.maximum(s * returns, -0.999)).mean() * 100 for s in scale]
    fig, ax = plt.subplots(figsize=(7, 3.6))
    ax.plot(scale, average, color=ORANGE, linewidth=2)
    ax.plot(scale, compound, color=BLUE, linewidth=2)
    ax.text(scale[-1], average[-1], " average day", color=ORANGE, fontsize=8, va="center")
    ax.text(scale[-1], compound[-1], " compound growth", color=BLUE, fontsize=8, va="center")
    best = scale[int(np.argmax(compound))]
    ax.axvline(1.0, color=GREY, linewidth=1, linestyle="--")
    ax.set_xlabel("share of the account in the day's stock (1 = the cash account)")
    ax.set_ylabel("% a day")
    save(
        fig,
        ax,
        "exposure",
        f"Compound growth peaks at {best:.1f}x exposure; the average keeps rising",
    )

def inputs():
    models = pickle.load(open(trees.MODEL_PATH, "rb"))["models"]
    splits = sum(model.feature_importances_ for model in models).astype(float)
    n = len(features.NAMES)
    used = splits[:n] + splits[n:]  # a feature and its within-day rank count together
    top = np.argsort(used)[-15:]
    fig, ax = plt.subplots(figsize=(6, 4.2))
    ax.barh([features.NAMES[k] for k in top], used[top] / used.sum() * 100, color=BLUE, height=0.6)
    ax.set_xlabel("share of all splits, %")
    save(fig, ax, "inputs", "The inputs the trees split on most")

def main():
    os.makedirs(OUT, exist_ok=True)
    rows = json.load(open(validate.RESULTS))
    equity(rows)
    by_period(rows)
    distribution(rows, trees.Dataset("iex"))
    two_groups(
        rows,
        "volatility",
        "The best-ranked stock inside and outside the most volatile fifth",
        ["best-ranked among the most volatile fifth", "best-ranked among the rest"],
        lambda chosen, k: [r["ret_wild" if k == 0 else "ret_calm"] for r in chosen],
    )
    two_groups(
        rows,
        "picks",
        "Days the pick was a fund against days it was a stock",
        ["the pick was a leveraged or index fund", "the pick was a stock"],
        lambda chosen, k: [r["ret"] for r in chosen if (r["sym"] in features.FUNDS) == (k == 0)],
    )
    exposure(rows)
    inputs()
    print(f"figures written to {OUT}/")

if __name__ == "__main__":
    main()
