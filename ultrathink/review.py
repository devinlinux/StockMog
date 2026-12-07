import numpy as np

from . import features
from .trees import SLOT

HEADLINES = 12  # newest headlines sent
INDEX_FUNDS = ("SPY", "QQQ", "IWM")

# the answer to the console's review, a lookup of what the preparation and the 0950 decision
# already computed where decided is None before 0950
def build(sym, today, decided, advisor):
    ranked = int(today.universe.sum())
    if sym not in today.syms or not today.universe[today.syms.index(sym)]:
        return dict(error=f"{sym} is not one of the {ranked} stocks the model ranks today")

    j = today.syms.index(sym)
    answer = dict(error="", tree_rank=0, ranked=ranked, expected_bp=0.0)
    answer.update(reasoner_ranks=[], loss_risk=0.0, evidence=[])

    if decided and sym in decided["score"]:
        answer["tree_rank"] = decided["order"].index(sym) + 1
        answer["ranked"] = len(decided["order"])
        answer["expected_bp"] = decided["score"][sym] * 100
        thought = decided["thought"]

        if thought and sym in thought["syms"]:
            ranks, risk, shares = advisor.reading(thought, thought["syms"].index(sym))
            answer.update(reasoner_ranks=ranks, loss_risk=risk)
            answer["evidence"] = [dict(name=name, share=share) for name, share in shares]

    answer.update(news(advisor.news if advisor else None, j))
    answer["facts"] = facts(today, j, decided)
    return answer

# tone and count of the stock's headlines over the week and four weeks, the average tone of
# each trading day oldest first, and the newest headlines
def news(reader, j):
    if reader is None:
        empty = dict(tone_week=0.0, headlines_week=0, tone_month=0.0, headlines_month=0)
        return dict(empty, tone_by_day=[], headlines=[])

    times, tones, texts, day = reader.of_stock(j)
    n_days = len(reader.cut)
    week = day >= n_days - 5

    def mean(values):
        return float(values.mean()) if len(values) else 0.0

    newest = zip(times[:HEADLINES], tones[:HEADLINES], texts[:HEADLINES])
    return dict(
        tone_week=mean(tones[week]),
        headlines_week=int(week.sum()),
        tone_month=mean(tones),
        headlines_month=len(tones),
        tone_by_day=[mean(tones[day == d]) for d in range(n_days)],
        headlines=[dict(t=int(t), tone=float(tone), text=text) for t, tone, text in newest],
    )

# the numbers the models use about this stock as labelled text
def facts(today, j, decided):
    sym = today.syms[j]
    known = {k: float(today.ctx[k][-1, j]) for k in ("dvol", "prev_day", "r5", "r20", "on20")}
    with np.errstate(all="ignore"):
        usual_dollars = float(np.nanmedian(today.summary[2][-60:, j]))

    kind = "stock"
    if sym in features.FUNDS:
        kind = "index fund" if sym in INDEX_FUNDS else "leveraged fund"

    def percent(log_return):
        return f"{(np.exp(log_return) - 1) * 100:+.1f} %"

    rows = [
        ("kind", 0.0, kind),
        ("20-day volatility", known["dvol"], f"{known['dvol'] * 100:.1f} % a day"),
        ("yesterday", known["prev_day"], percent(known["prev_day"])),
        ("last 5 days", known["r5"], percent(known["r5"])),
        ("last 20 days", known["r20"], percent(known["r20"])),
        ("average overnight move, 20 days", known["on20"], f"{known['on20'] * 100:+.2f} %"),
        ("usual trading, 60 days", usual_dollars, f"${usual_dollars / 1e9:.2f} billion a day"),
    ]

    if decided:
        bars, x = decided["bars"], decided["x"]
        with np.errstate(all="ignore"):
            gap = float(np.log(bars["o"][0, j] / today.ctx["prev_close"][-1, j]))
            morning = float(np.log(bars["c"][SLOT, j] / bars["o"][0, j]))

        volume = float(np.exp(x[j, features.NAMES.index("rvol_cum")]))
        rows += [
            ("gap at the open", gap, percent(gap)),
            ("open to 09:50", morning, percent(morning)),
            ("opening volume", volume, f"{volume:.1f} x its usual"),
        ]
    return [dict(label=label, value=text) for label, value, text in rows if np.isfinite(value)]
