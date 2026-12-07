import datetime as dt
import re

import httpx
import numpy as np
import torch

from .live import ET, alpaca_headers, get_json

EMBEDDER = "BAAI/bge-small-en-v1.5"
TONE_MODEL = "mrm8488/distilroberta-finetuned-financial-news-sentiment-analysis"
ARCHIVE = "data/news/unified.parquet"
NEWS_URL = "https://data.alpaca.markets/v1beta1/news"
UTC = dt.timezone.utc
LEVERED = {"NVDL": "NVDA", "TSLL": "TSLA"}  # single stock funds read their stock's news

# what a headline is about by keyword
TOPICS = {
    "earnings": r"earnings|q[1-4] (results|revenue|profit|sales)|quarterly (results|report|profit)"
    r"|eps|reports? (first|second|third|fourth)[- ]quarter|beats?|misses|tops estimates",
    "guidance": r"guidance|outlook|forecast|raises? (full[- ]year|fy)|cuts? (full[- ]year|fy)"
    r"|lowers? (outlook|forecast|guidance)|warns?",
    "upgrade": r"upgrades?|upgraded|raises? price target|price target (raised|increased)"
    r"|initiates? .* (buy|overweight|outperform)|outperform|overweight",
    "downgrade": r"downgrades?|downgraded|cuts? price target|lowers? price target"
    r"|price target (cut|lowered)|underperform|underweight",
    "deal": r"acquir\w+|merger|to buy|takeover|buyout|bid for|stake in|spin[- ]?off|divest\w*",
    "offering": r"offering|convertible notes?|secondary|dilut\w+|raises? \$|prices? .* (shares|notes)",
    "legal": r"lawsuit|sues?|sued|probe|investigation|subpoena|settle\w*|recall|fraud|sec charges"
    r"|antitrust",
    "product": r"fda|approval|approved|launch\w*|unveils?|contract|awarded|partnership"
    r"|trial results?|phase [1-3]",
}

TOPIC_PATTERNS = [re.compile(rf"\b({pattern})\b") for pattern in TOPICS.values()]

def clock_ns(date, hour, minute):
    day = dt.datetime(date // 10000, date // 100 % 100, date % 100, hour, minute, tzinfo=ET)
    return int(day.timestamp() * 1e9)


class Encoder:
    def __init__(self, device):
        from transformers import AutoModel, AutoModelForSequenceClassification, AutoTokenizer

        self.device = device
        self.embed_tokens = AutoTokenizer.from_pretrained(EMBEDDER)
        self.embedder = AutoModel.from_pretrained(EMBEDDER).to(device).eval()
        self.tone_tokens = AutoTokenizer.from_pretrained(TONE_MODEL)
        self.tone = AutoModelForSequenceClassification.from_pretrained(TONE_MODEL).to(device).eval()

        if device == "cuda":
            self.embedder.half()
            self.tone.half()

        labels = {name.lower(): k for k, name in self.tone.config.id2label.items()}
        self.positive, self.negative = labels["positive"], labels["negative"]

    @torch.no_grad()
    def __call__(self, texts, batch=512):
        embeddings = np.zeros((len(texts), 384), np.float16)
        tones = np.zeros(len(texts), np.float32)
        by_length = np.argsort([len(text) for text in texts])  # similar lengths batch well

        for i in range(0, len(texts), batch):
            rows = by_length[i : i + batch]
            chunk = [texts[k] for k in rows]
            options = dict(padding=True, truncation=True, max_length=64, return_tensors="pt")

            tokens = self.embed_tokens(chunk, **options).to(self.device)
            first = self.embedder(**tokens).last_hidden_state[:, 0].float()
            unit = torch.nn.functional.normalize(first, dim=-1)
            embeddings[rows] = unit.cpu().numpy().astype(np.float16)

            tokens = self.tone_tokens(chunk, **options).to(self.device)
            p = torch.softmax(self.tone(**tokens).logits.float(), -1)
            tones[rows] = (p[:, self.positive] - p[:, self.negative]).cpu().numpy()
        return embeddings, tones

# live headlines that name at most three symbols
def fetch_headlines(start, end, syms):
    client = httpx.Client(timeout=20, headers=alpaca_headers())
    stamp = "%Y-%m-%dT%H:%M:%SZ"
    params = dict(start=start.strftime(stamp), end=end.strftime(stamp), limit=50, sort="asc")
    params["include_content"] = "false"
    wanted, rows = set(syms), []

    for _ in range(120):
        page = get_json(client, NEWS_URL, params)
        for item in page.get("news", []):
            named = item.get("symbols") or []
            text = (item.get("headline") or "").strip()[:300]
            if len(text) < 12 or len(named) > 3:
                continue

            created = dt.datetime.fromisoformat(item["created_at"].replace("Z", "+00:00"))
            funds = [fund for fund, stock in LEVERED.items() if stock in named]
            rows += [
                (int(created.timestamp() * 1e9), s, text) for s in named + funds if s in wanted
            ]

        if not page.get("next_page_token"):
            break
        params["page_token"] = page["next_page_token"]
    return rows


def topic_flags(texts):
    flags = [[bool(p.search(text.lower())) for p in TOPIC_PATTERNS] for text in texts]
    return np.array(flags, dtype=bool).reshape(len(texts), len(TOPICS))

# dates are consecutive trading days, training passes the whole history and a trading day
# passes the four weeks before it and itself and uses the last row
class News:
    def __init__(self, syms, dates, device, live=False):
        import polars as pl

        self.syms, self.device, self.live = syms, device, live
        self.index = {sym: j for j, sym in enumerate(syms)}

        # a headline counts for the first day whose 0945 cut off it precedes
        self.cut = np.array([clock_ns(int(d), 9, 45) for d in dates])
        self.close = np.array([clock_ns(int(d), 16, 0) for d in dates])

        # the distinct headlines read so far and what the models made of each
        self.texts, self.number = [], {}
        self.embeddings = np.zeros((0, 384), np.float16)
        self.tones = np.zeros(0, np.float32)
        self.topics = np.zeros((0, len(TOPICS)), bool)
        self.encoder = None

        # one item per headline and symbol
        self.time, self.sym, self.text = (np.zeros(0, np.int64) for _ in range(3))
        self.exact = np.zeros(0, bool)

        archive = pl.read_parquet(ARCHIVE, columns=["known", "exact", "sym", "headline"])
        start = int(self.cut[0]) - 86400 * 10**9
        time_ns = pl.col("known").dt.epoch("ns")
        window = archive.filter((time_ns >= start) & (time_ns < int(self.cut[-1])))
        times = window.select(time_ns)["known"].to_list()

        self.add(
            times, window["exact"].to_list(), window["sym"].to_list(), window["headline"].to_list()
        )
        self.fetched_to = max([start, *times])

    # add items and read any headline the models have not seen yet
    def add(self, times, exact, syms, texts):
        unread = sorted(set(texts) - self.number.keys())
        if unread:
            self.encoder = self.encoder or Encoder(self.device)
            embeddings, tones = self.encoder(unread)
            self.number.update({text: len(self.texts) + k for k, text in enumerate(unread)})
            self.texts += unread
            self.embeddings = np.concatenate([self.embeddings, embeddings])
            self.tones = np.concatenate([self.tones, tones])
            self.topics = np.concatenate([self.topics, topic_flags(unread)])

        known = [k for k, sym in enumerate(syms) if sym in self.index]
        self.time = np.concatenate([self.time, np.array(times, np.int64)[known]])
        self.exact = np.concatenate([self.exact, np.array(exact, bool)[known]])
        self.sym = np.concatenate([self.sym, [self.index[syms[k]] for k in known]]).astype(np.int64)
        self.text = np.concatenate([self.text, [self.number[texts[k]] for k in known]]).astype(
            np.int64
        )

    # pull the live headlines since the last pull up to today's cut off
    def refresh(self):
        end = min(int(dt.datetime.now(UTC).timestamp() * 1e9), int(self.cut[-1]))
        if not self.live or end <= self.fetched_to:
            return

        since = dt.datetime.fromtimestamp(self.fetched_to / 1e9, UTC)
        until = dt.datetime.fromtimestamp(end / 1e9, UTC)
        seen = {(self.syms[j], self.texts[h]) for j, h in zip(self.sym, self.text)}
        rows = [row for row in fetch_headlines(since, until, self.syms) if row[1:] not in seen]
        rows = list({row[1:]: row for row in reversed(rows)}.values())  # first of each duplicate

        if rows:
            times, syms, texts = zip(*rows)
            self.add(times, [True] * len(rows), syms, texts)
        self.fetched_to = end

    # the day each item counts for, whether it is fresh, and its day and symbol cell
    def windows(self):
        day = np.searchsorted(self.cut, self.time, side="left")
        previous_close = np.where(day > 0, self.close[np.maximum(day - 1, 0)], -1)
        return day, self.time > previous_close, day * len(self.syms) + self.sym

    # 18 numbers on each stock's news for each day and whether it has any
    def summary(self):
        day, fresh, cell = self.windows()
        shape = (len(self.cut), len(self.syms))
        tone = self.tones[self.text]

        def count(mask, weight=None):
            weights = None if weight is None else weight[mask]
            total = np.bincount(cell[mask], weights, shape[0] * shape[1])
            return total.reshape(shape).astype(np.float32)

        def week_before(a):
            out = np.zeros_like(a)
            for k in range(1, 6):
                out[k:] += a[:-k]
            return out

        n_night, n_session = count(fresh), count(~fresh)
        tone_night, tone_session = count(fresh, tone), count(~fresh, tone)
        n_week = week_before(n_night + n_session)

        worst = np.full(shape[0] * shape[1], np.inf, np.float32)
        np.minimum.at(worst, cell[fresh], tone[fresh])

        with np.errstate(all="ignore"):
            columns = [
                np.log1p(n_night),
                np.log1p(n_session),
                np.log1p(n_week),
                tone_night / n_night,
                np.where(n_night > 0, worst.reshape(shape), np.nan),
                tone_session / n_session,
                week_before(tone_night + tone_session) / n_week,
                count(fresh & (tone < -0.5)),
                count(fresh & (tone > 0.5)),
            ]
        topics = self.topics[self.text]
        columns += [np.minimum(count(topics[:, k]), 3) for k in range(len(TOPICS))]

        # a day is covered when the news feed delivered something on it or a neighbour
        any_news = (n_night + n_session).sum(1) > 0
        covered = any_news.copy()
        covered[1:] |= any_news[:-1]
        covered[:-1] |= any_news[1:]

        columns.append(np.broadcast_to(covered[:, None], shape).astype(np.float32))
        numbers = np.nan_to_num(np.stack(columns, -1)) * covered[:, None, None]
        return numbers.astype(np.float32), (n_night + n_session) > 0

    # each stock's n newest headlines for each day as rows in the readings and 12 numbers each
    def tokens(self, n):
        day, fresh, cell = self.windows()
        cells = len(self.cut) * len(self.syms)
        order = np.lexsort((-self.time, cell))  # by cell and newest first inside each
        position = np.arange(len(order)) - np.searchsorted(cell[order], cell[order])
        rows, slot = order[position < n], position[position < n]

        ids = np.full((cells, n), -1, np.int64)
        ids[cell[rows], slot] = self.text[rows]
        age_hours = (self.cut[day[rows]] - self.time[rows]) / 3.6e12
        age = np.log1p(np.clip(age_hours, 0, 200)) / 3
        head = np.stack([age, fresh[rows], self.exact[rows], self.tones[self.text[rows]]], 1)

        numbers = np.zeros((cells, n, 4 + len(TOPICS)), np.float16)
        numbers[cell[rows], slot] = np.concatenate([head, self.topics[self.text[rows]]], 1)
        shape = (len(self.cut), len(self.syms), n)
        return ids.reshape(shape), numbers.reshape(*shape, -1)

    # one stock's distinct headlines newest first with their tones and the day each counts for
    def of_stock(self, j):
        rows = np.nonzero(self.sym == j)[0]
        rows = rows[np.argsort(-self.time[rows], kind="stable")]
        rows = rows[np.sort(np.unique(self.text[rows], return_index=True)[1])]
        day = np.searchsorted(self.cut, self.time[rows], side="left")
        texts = [self.texts[k] for k in self.text[rows]]
        return self.time[rows], self.tones[self.text[rows]], texts, day

    # the stocks with the most one sided news since yesterday's close
    def briefing(self, top=5):
        by_stock = {}
        for j, h in zip(
            self.sym[self.time >= self.close[-2]], self.text[self.time >= self.close[-2]]
        ):
            by_stock.setdefault(self.syms[j], []).append((float(self.tones[h]), self.texts[h]))

        rows = []
        for sym, read in by_stock.items():
            tones = [tone for tone, _ in read]
            strongest = max(read, key=lambda item: abs(item[0]))[1]
            rows.append((sym, len(read), float(np.mean(tones)), strongest))

        rows.sort(key=lambda row: -abs(row[2]) * np.log1p(row[1]))
        return rows[:top], sum(len(read) for read in by_stock.values())
