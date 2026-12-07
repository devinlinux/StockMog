import math
import time

import numpy as np
import torch
from torch.nn import functional as F

from . import features, reasoner
from .news import News
from .trees import SLOT, Dataset

# settings were chosen on walk forward years before 20260630 and are fixed
FIRST_DAY = 20200801
NETWORKS = 2  # trained from different seeds and averaged
EPOCHS = 24
DAYS_PER_STEP = 8
MIN_STOCKS = 30  # a day needs this many usable stocks
SETTINGS = dict(d=64, heads=4, drop=0.2, T=4, H=6)  # width, heads, dropout, steps, headlines
LEARNING_RATE = 1e-3
WEIGHT_DECAY = 0.02
CLIP = 10.0  # outcomes are in percent against the day's median stock and clipped to this
TEMPERATURE = 2.0  # of the ranking target
RANK_WEIGHT, PARTS_WEIGHT, RISK_WEIGHT = 0.5, 0.5, 0.3
BAD_LOSS = -4.0

# every day's evidence and outcomes in memory
class History:
    def __init__(self, first_day, device):
        self.device = device
        iex, sip = Dataset("iex"), Dataset("sip")
        self.dates, self.vol = iex.dates, iex.vol.astype(np.float64)
        panel = {k: np.load(f"{features.PANEL}/{k}.npy") for k in "ocv"}
        summary = features.daily_summary(panel["o"], panel["c"], panel["v"])
        self.moves, self.usual = reasoner.daily_moves(*summary[:3])
        opening = np.load(f"{features.PANEL}/iex_open.npz")
        self.bars = {k: opening[k][:, : SLOT + 1] for k in "ohlcv"}

        # the return to the next open, its part to the close, and its overnight part in percent
        overnight = np.full_like(iex.ret, np.nan)
        overnight[:-1] = self.moves[1:, :, 0]
        self.outcome = np.stack([iex.ret, iex.ret - overnight, overnight], -1) * 100
        known = iex.ok & np.isfinite(overnight)

        # the same day seen through iex bars like live and through whole market bars
        self.usable = {"iex": known, "sip": known & sip.ok}
        self.ranks = {
            "iex": iex.x[..., len(features.NAMES) :],
            "sip": sip.x[..., len(features.NAMES) :],
        }
        enough = self.usable["iex"].sum(1) >= MIN_STOCKS
        self.days = np.nonzero(enough & (self.dates >= first_day))[0]

        # news for the training days and the week before the first of them
        self.first = self.days[0] - 6
        self.news = News(iex.syms, self.dates[self.first :], device)
        self.summary, self.has_news = self.news.summary()
        self.headlines = self.news.tokens(SETTINGS["H"])

    # inputs for the usable stocks of day d and their outcomes
    def day(self, d, source):
        idx = np.nonzero(self.usable[source][d])[0]
        k = d - self.first
        ids, numbers = self.headlines
        news = (self.summary[k], self.has_news[k], ids[k], numbers[k], self.news.embeddings)
        bars = {name: a[d] for name, a in self.bars.items()}
        moves = self.moves[d - reasoner.HISTORY_DAYS : d]

        x = reasoner.day_tensors(
            idx,
            self.ranks[source][d, idx],
            bars,
            moves,
            self.vol[d],
            self.usual[d],
            news,
            self.device,
        )
        return x, torch.as_tensor(self.outcome[d, idx], dtype=torch.float32, device=self.device)

# one day's verdicts against its outcomes where later steps count more
def loss(verdicts, outcome):
    bad = (outcome[:, 0] < BAD_LOSS).float()
    excess = (outcome - outcome.median(0).values).clamp(-CLIP, CLIP)
    ranking = torch.softmax(excess[:, 0] / TEMPERATURE, 0)
    total = 0.0

    for t, verdict in enumerate(verdicts):
        error = F.smooth_l1_loss(verdict[:, :3], excess, reduction="none").mean(0)
        number = error[0] + PARTS_WEIGHT * (error[1] + error[2])
        rank = -(ranking * torch.log_softmax(verdict[:, 0], 0)).sum()
        risk = F.binary_cross_entropy_with_logits(verdict[:, 3], bad)
        total = total + (t + 1) * (number + RANK_WEIGHT * rank + RISK_WEIGHT * risk)
    return total / sum(range(1, len(verdicts) + 1))

# train one network on all of the history's days
def fit(history, seed, epochs):
    torch.manual_seed(seed)
    rng = np.random.default_rng(seed)
    net = reasoner.Reasoner(SETTINGS, history.summary.shape[-1]).to(history.device)
    optimiser = torch.optim.AdamW(net.parameters(), lr=LEARNING_RATE, weight_decay=WEIGHT_DECAY)
    steps = epochs * math.ceil(len(history.days) / DAYS_PER_STEP)
    schedule = torch.optim.lr_scheduler.OneCycleLR(
        optimiser, LEARNING_RATE, total_steps=steps, pct_start=0.15
    )

    net.train()
    for epoch in range(epochs):
        started, total = time.time(), 0.0
        order = rng.permutation(history.days)

        for a in range(0, len(order), DAYS_PER_STEP):
            days = order[a : a + DAYS_PER_STEP]

            # half the steps show the days through whole market bars like the trees train
            market = all(history.usable["sip"][d].sum() >= MIN_STOCKS for d in days)
            source = "sip" if market and rng.random() < 0.5 else "iex"

            error = 0.0
            for d in days:
                x, outcome = history.day(d, source)
                error = error + loss(net(x)[0], outcome) / len(days)

            optimiser.zero_grad()
            error.backward()
            torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
            optimiser.step()
            schedule.step()
            total += error.item() * len(days)

        seconds = time.time() - started
        print(
            f"network {seed + 1}, epoch {epoch + 1}/{epochs}: loss {total / len(order):.4f}, {seconds:.0f} s",
            flush=True,
        )
    return net.eval()

def main(path=reasoner.MODEL_PATH, first_day=FIRST_DAY, epochs=EPOCHS):
    device = "cuda" if torch.cuda.is_available() else "cpu"
    history = History(first_day, device)
    last = int(history.dates[history.days[-1]])
    print(f"{len(history.days)} days through {last}, {len(history.news.texts):,} headlines read")

    nets = [fit(history, seed, epochs) for seed in range(NETWORKS)]
    states = [{k: v.cpu() for k, v in net.state_dict().items()} for net in nets]
    saved = dict(cfg=SETTINGS, n_txt=history.summary.shape[-1], states=states)
    torch.save(dict(saved, trained_through=last, days=len(history.days)), path)
    print(f"saved {path}")

if __name__ == "__main__":
    main()
