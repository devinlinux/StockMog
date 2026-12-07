import time

import numpy as np
import torch
from torch import nn

from .news import News
from .trees import SLOT

MODEL_PATH = "data/models/live_model.pt"
HISTORY_DAYS = 20
NEWS_DAYS = 20  # the network reads the last week and the stock review shows all four
HEADLINE_NUMBERS = 12
EVIDENCE = ["opening features", "opening bars", "20-day history", "SEC filings", "news summary"]
EMPTY_PLACE = 3  # the filings place which is always hidden
EVIDENCE_DROP = 0.25  # training hides each kind of evidence except the features this often
HEADLINE_DROP = 0.15

# the overnight move, the session move, and dollars traded against the usual for each past day
# and stock, plus the usual dollars as the median of the 60 days before each day and the next
def daily_moves(day_open, day_close, dollars):
    day_open, day_close, dollars = (a.astype(np.float64) for a in (day_open, day_close, dollars))
    n_days, n_stocks = dollars.shape
    usual = np.full((n_days + 1, n_stocks), np.nan)
    moves = np.full((n_days, n_stocks, 3), np.nan)

    with np.errstate(all="ignore"):
        for d in range(60, n_days + 1):
            usual[d] = np.nanmedian(dollars[d - 60 : d], 0)
        moves[1:, :, 0] = np.log(day_open[1:] / day_close[:-1])
        moves[:, :, 1] = np.log(day_close / day_open)
        moves[:, :, 2] = np.log(dollars / usual[:-1])
    return moves, usual

# the network's inputs for the stocks idx of one day, built the same way in training and live
def day_tensors(idx, ranks, bars, moves, vol, usual, news, device):
    shape = np.zeros((len(vol), SLOT + 1, 3), np.float32)
    history = moves.transpose(1, 0, 2).copy()

    with np.errstate(all="ignore"):
        history[:, :, :2] /= vol[:, None, None]
        for s in range(SLOT + 1):
            dollars = bars["v"][s] * bars["c"][s]
            shape[:, s, 0] = np.log(bars["c"][s] / bars["o"][0]) / vol
            shape[:, s, 1] = np.log(bars["h"][s] / bars["l"][s]) / vol

            # iex prints about 3.5% of the market's volume with 78 bars a day
            shape[:, s, 2] = np.log1p(dollars / (usual * 0.035 / 78))

    summary, has_news, ids, numbers, embeddings = news
    ids = ids[idx]

    def tensor(a, dtype=torch.float32):
        return torch.as_tensor(np.asarray(a), dtype=dtype, device=device)

    return dict(
        tab=tensor(ranks * 3.4),
        bars=tensor(np.clip(np.nan_to_num(shape[idx]), -8, 8)),
        hist=tensor(np.clip(np.nan_to_num(history[idx]), -6, 6)),
        news=tensor(summary[idx]),
        has_news=tensor(has_news[idx], torch.bool),
        hl_ok=tensor(ids >= 0, torch.bool),
        hl_emb=tensor(embeddings[np.maximum(ids, 0)]),
        hl_num=tensor(numbers[idx]),
    )

# multi head attention that also returns its weights averaged over the heads
class Attention(nn.Module):
    def __init__(self, d, heads, drop):
        super().__init__()
        self.h = heads
        self.q, self.k, self.v, self.o = (nn.Linear(d, d) for _ in range(4))
        self.drop = nn.Dropout(drop)

    def forward(self, query, memory, ignore):
        rows, n_query, d = query.shape
        n_memory = memory.shape[1]

        def split(x, n):
            return x.view(rows, n, self.h, d // self.h).transpose(1, 2)

        scores = split(self.q(query), n_query) @ split(self.k(memory), n_memory).transpose(-1, -2)
        scores = scores / (d // self.h) ** 0.5
        weights = torch.softmax(scores.masked_fill(ignore[:, None, None, :], -1e9), -1)
        mixed = (self.drop(weights) @ split(self.v(memory), n_memory)).transpose(1, 2)
        return self.o(mixed.reshape(rows, n_query, d)), weights.mean(1)

# the layer names match the saved weights
class Reasoner(nn.Module):
    def __init__(self, cfg, n_news):
        super().__init__()
        d, drop = cfg["d"], cfg["drop"]
        self.steps = cfg["T"]

        def mlp(n_in):
            return nn.Sequential(
                nn.Linear(n_in, 2 * d), nn.GELU(), nn.Dropout(drop), nn.Linear(2 * d, d)
            )

        encoders = dict(tab=mlp(47), bars=mlp((SLOT + 1) * 3), news=mlp(n_news))
        self.enc = nn.ModuleDict(dict(encoders, hl=mlp(HEADLINE_NUMBERS)))
        self.hist = nn.GRU(3, d, batch_first=True)
        self.hl_e = nn.Sequential(nn.Dropout(0.3), nn.Linear(384, d))
        self.no_news = nn.Parameter(torch.zeros(d))
        self.typ = nn.Parameter(torch.zeros(len(EVIDENCE) + 1, d))
        self.init = nn.Parameter(torch.zeros(d))
        self.step = nn.Parameter(torch.zeros(self.steps, d))
        self.read = Attention(d, cfg["heads"], drop)
        self.peer = Attention(d, cfg["heads"], drop)
        self.ne, self.n1, self.n2, self.n3, self.no = (nn.LayerNorm(d) for _ in range(5))
        self.ff = mlp(d)
        self.drop = nn.Dropout(drop)
        self.head = nn.Linear(d, 4)

    # one token per kind of evidence and one per headline
    def evidence(self, x):
        has_news = x["has_news"].unsqueeze(-1).float()
        features = self.enc["tab"](x["tab"])
        kinds = [
            features,
            self.enc["bars"](x["bars"].flatten(-2)),
            self.hist(x["hist"])[1][-1],
            torch.zeros_like(features),
            has_news * self.enc["news"](x["news"]) + (1 - has_news) * self.no_news,
        ]

        tokens = torch.stack([token + self.typ[k] for k, token in enumerate(kinds)], 1)
        headlines = self.hl_e(x["hl_emb"]) + self.enc["hl"](x["hl_num"]) + self.typ[len(EVIDENCE)]
        tokens = torch.cat([tokens, headlines], 1)

        hidden = torch.zeros(tokens.shape[:2], dtype=torch.bool, device=tokens.device)
        hidden[:, len(EVIDENCE) :] = ~x["hl_ok"]
        hidden[:, EMPTY_PLACE] = True

        # the network must cope without any one kind of evidence
        if self.training:
            lost = torch.rand(len(tokens), len(EVIDENCE), device=tokens.device) < EVIDENCE_DROP
            lost[:, 0] = False
            hidden[:, : len(EVIDENCE)] |= lost
            unread = torch.rand_like(headlines[..., 0]) < HEADLINE_DROP
            hidden[:, len(EVIDENCE) :] |= lost[:, 4:5] | unread
        return self.ne(tokens), hidden

    def forward(self, x):
        tokens, hidden = self.evidence(x)
        n_stocks = tokens.shape[0]
        everyone = torch.zeros(1, n_stocks, dtype=torch.bool, device=tokens.device)
        thought = self.init.expand(n_stocks, -1)
        verdicts, reads, peers, thoughts = [], [], [], []

        for t in range(self.steps):
            thought = thought + self.step[t]

            # read this stock's evidence guided by the current thought
            read, weights = self.read(self.n1(thought).unsqueeze(1), tokens, hidden)
            thought = thought + self.drop(read[:, 0])

            # compare with the other stocks of the day
            others = self.n2(thought).unsqueeze(0)
            compared, peer_weights = self.peer(others, others, everyone)
            thought = thought + self.drop(compared[0])

            # update the thought and give a verdict
            thought = thought + self.ff(self.n3(thought))
            verdicts.append(self.head(self.no(thought)))
            reads.append(weights[:, 0])
            peers.append(peer_weights[0])
            thoughts.append(thought)
        return torch.stack(verdicts), torch.stack(reads), torch.stack(peers), torch.stack(thoughts)


class Advisor:
    def __init__(self, path=MODEL_PATH):
        saved = torch.load(path, map_location="cpu", weights_only=False)
        self.device = "cuda" if torch.cuda.is_available() else "cpu"
        self.n_headlines = saved["cfg"]["H"]
        self.nets = []

        for weights in saved["states"]:
            net = Reasoner(saved["cfg"], saved["n_txt"])

            # a model from the earlier version carries a filings encoder so leave it behind
            net.load_state_dict({k: v for k, v in weights.items() if "enc.sec" not in k})
            self.nets.append(net.to(self.device).eval())

        self.params = sum(p.numel() for net in self.nets for p in net.parameters())
        self.news = None

    # before the open load 20 days of history per stock and four weeks of headlines
    def prepare(self, today, live):
        self.syms, self.news = today.syms, None
        moves, usual = daily_moves(*today.summary[:3])
        self.moves, self.usual = moves[-HISTORY_DAYS:], usual[-1]
        self.vol = today.ctx["dvol"][-1].astype(np.float64)
        dates = [*today.past_dates[-NEWS_DAYS:], today.date]
        self.news = News(self.syms, dates, self.device, live)

    def inputs(self, x, usable, bars):
        idx = np.nonzero(usable)[0]
        ranks = x[idx].argsort(0).argsort(0).astype(np.float32) / max(len(idx) - 1, 1) - 0.5
        summary, has_news = self.news.summary()
        ids, numbers = self.news.tokens(self.n_headlines)
        self.headline_ids = ids[-1]
        news = (summary[-1], has_news[-1], ids[-1], numbers[-1], self.news.embeddings)
        return idx, day_tensors(
            idx, ranks, bars, self.moves, self.vol, self.usual, news, self.device
        )

    # run the networks and average the scores and trace over them
    @torch.no_grad()
    def think(self, x, usable, bars):
        started = time.time()
        idx, tensors = self.inputs(x, usable, bars)
        runs = [net(tensors) for net in self.nets]
        verdicts = torch.stack([run[0] for run in runs])  # nets, steps, stocks, 4
        first = verdicts[..., 0]
        standard = (first - first.mean(-1, keepdim=True)) / (first.std(-1, keepdim=True) + 1e-9)

        def mean(k):
            return torch.stack([run[k] for run in runs]).mean(0).cpu().numpy()

        return dict(
            idx=idx,
            syms=[self.syms[j] for j in idx],
            score=standard[:, -1].mean(0).cpu().numpy(),  # final ranking score per stock
            steps=standard.mean(0).cpu().numpy(),  # the score after each step
            verdict=mean(0),
            read=mean(1),
            peer=mean(2)[-1],
            thought=mean(3),
            ms=(time.time() - started) * 1000,
        )

    # one stock's rank after each step, its loss risk, and its evidence shares largest first
    def reading(self, thought, row):
        steps = thought["steps"]
        ranks = [int((steps[t] > steps[t, row]).sum()) + 1 for t in range(len(steps))]
        risk = 1 / (1 + np.exp(-thought["verdict"][-1, row, 3]))
        read = thought["read"][-1, row]

        shares = [(EVIDENCE[k], float(read[k])) for k in range(len(EVIDENCE)) if k != EMPTY_PLACE]
        shares.append(("headlines", float(read[len(EVIDENCE) :].sum())))
        return ranks, float(risk), sorted(shares, key=lambda share: -share[1])

    # a few lines on one stock with how its rank moved and what was read
    def explain(self, thought, row):
        ranks, risk, shares = self.reading(thought, row)
        read = thought["read"][-1, row]
        top = ", ".join(f"{name} {share * 100:.0f}%" for name, share in shares[:3])
        path = " > ".join(str(rank) for rank in ranks)

        sym, n = thought["syms"][row], len(thought["syms"])
        lines = [f"{sym}: rank {path} of {n}, loss risk {risk * 100:.0f}%", f"    read {top}"]
        headline = int(np.argmax(read[len(EVIDENCE) :]))
        item = self.headline_ids[thought["idx"][row], headline]

        if item >= 0 and read[len(EVIDENCE) + headline] > 0.03:
            text = self.news.texts[item]
            lines.append(f'    "{text[:74]}" tone {self.news.tones[item]:+.1f}')
        return lines

    # peer attention, the thought space and the top stock's activations for the TUI
    def telemetry(self, thought, names):
        rows = [thought["syms"].index(sym) for sym in names]
        peer = thought["peer"][np.ix_(rows, rows)]
        final = thought["thought"][-1]
        centred = final - final.mean(0)
        axes = np.linalg.svd(centred, full_matrices=False)[2][:2]
        flat = centred @ axes.T
        flat = flat / max(float(np.abs(flat).max()), 1e-9)
        top = rows[0]

        layers = [
            dict(name=f"step {t + 1}", values=np.tanh(thought["thought"][t, top]))
            for t in range(len(thought["thought"]))
        ]
        layers.append(dict(name="reading", values=np.tanh(thought["read"][:, top].reshape(-1) * 3)))
        layers.append(
            dict(name="verdict", values=np.tanh(thought["verdict"][:, top].reshape(-1) / 2))
        )

        return dict(
            attention=dict(
                rows=names, cols=names, w=peer / np.maximum(peer.sum(1, keepdims=True), 1e-9)
            ),
            latent=[
                dict(sym=s, x=float(flat[r, 0]), y=float(flat[r, 1])) for s, r in zip(names, rows)
            ],
            activations=layers,
        )
