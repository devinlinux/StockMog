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


class News:
    def __init__(self, syms, dates, device, live):
        import polars as pl

        self.syms, self.device, self.live = syms, device, live
        self.index = {sym: j for j, sym in enumerate(syms)}

        # a headline counts for the first day whose 0945 cut off it precedes
        self.cut = np.array([clock_ns(int(d), 9, 45) for d in dates])
        self.close = np.array([clock_ns(int(d), 16, 0) for d in dates])
        self.items = []  # (time, exact time known, symbol index, text) oldest first
        self.seen = set()
        self.read = {}  # text to (embedding, tone)
        self.encoder = None

        start = self.cut[0] - 86400 * 10**9
        time_ns = pl.col("known").dt.epoch("ns")
        archive = pl.read_parquet(ARCHIVE).filter((time_ns >= start) & (time_ns < self.cut[-1]))
        columns = archive.select(time_ns.alias("t"), "exact", "sym", "headline")

        for t, exact, sym, text in columns.iter_rows():
            self.add(t, exact, sym, text)
        self.fetched_to = max([start] + [item[0] for item in self.items])
        self.refresh()

    def add(self, t, exact, sym, text):
        if sym in self.index and (sym, text) not in self.seen:
            self.seen.add((sym, text))
            self.items.append((t, exact, self.index[sym], text))

    # pull the live headlines since the last pull and then read what is new
    def refresh(self):
        if self.live:
            end = min(int(dt.datetime.now(UTC).timestamp() * 1e9), int(self.cut[-1]))
            if end > self.fetched_to:
                start_time = dt.datetime.fromtimestamp(self.fetched_to / 1e9, UTC)
                end_time = dt.datetime.fromtimestamp(end / 1e9, UTC)
                for t, sym, text in fetch_headlines(start_time, end_time, self.syms):
                    self.add(t, True, sym, text)
                self.fetched_to = end

        unread = sorted({item[3] for item in self.items} - set(self.read))
        if unread:
            self.encoder = self.encoder or Encoder(self.device)
            embeddings, tones = self.encoder(unread)
            self.read.update(zip(unread, zip(embeddings, map(float, tones))))

    def arrays(self):
        t = np.array([item[0] for item in self.items], dtype=np.int64)
        sym = np.array([item[2] for item in self.items], dtype=np.int64)
        tone = np.array([self.read[item[3]][1] for item in self.items], dtype=np.float32)
        low = [item[3].lower() for item in self.items]
        topics = np.array([[bool(p.search(text)) for p in TOPIC_PATTERNS] for text in low])
        day = np.searchsorted(self.cut, t, side="left")

        # fresh means published after the previous session's close
        previous_close = np.where(day > 0, self.close[np.maximum(day - 1, 0)], -1)
        return t, sym, tone, topics.reshape(len(t), len(TOPICS)), day, t > previous_close

    # 18 numbers per stock on its news and whether it has any
    def summary(self):
        t, sym, tone, topics, day, fresh = self.arrays()
        last, n_syms = len(self.cut) - 1, len(self.syms)

        def count(mask, weight=None):
            weights = None if weight is None else weight[mask]
            return np.bincount(sym[mask], weights, n_syms).astype(np.float32)

        today = day == last
        overnight, session = today & fresh, today & ~fresh
        week = (day >= last - 5) & (day < last)
        n_night, n_session, n_week = count(overnight), count(session), count(week)

        worst = np.full(n_syms, np.inf, np.float32)
        np.minimum.at(worst, sym[overnight], tone[overnight])

        with np.errstate(all="ignore"):
            columns = [
                np.log1p(n_night),
                np.log1p(n_session),
                np.log1p(n_week),
                count(overnight, tone) / n_night,
                np.where(n_night > 0, worst, np.nan),
                count(session, tone) / n_session,
                count(week, tone) / n_week,
                count(overnight & (tone < -0.5)),
                count(overnight & (tone > 0.5)),
            ]
        columns += [np.minimum(count(today & topics[:, k]), 3) for k in range(len(TOPICS))]

        covered = bool((day >= last - 1).any())  # the news feed was working around today
        columns.append(np.full(n_syms, float(covered), np.float32))
        numbers = np.nan_to_num(np.stack(columns, 1)) * covered
        return numbers.astype(np.float32), (n_night + n_session) > 0

    # each stock's n newest headlines for today as item ids and 12 numbers each
    def tokens(self, n):
        t, sym, tone, topics, day, fresh = self.arrays()
        last = len(self.cut) - 1
        ids = np.full((len(self.syms), n), -1, np.int64)
        numbers = np.zeros((len(self.syms), n, 4 + len(TOPICS)), np.float32)
        filled = np.zeros(len(self.syms), np.int64)

        for k in np.argsort(-t, kind="stable"):
            slot = filled[sym[k]]
            if day[k] != last or slot >= n:
                continue

            filled[sym[k]] += 1
            ids[sym[k], slot] = k
            age_hours = (self.cut[last] - t[k]) / 3.6e12
            head = (np.log1p(np.clip(age_hours, 0, 200)) / 3, fresh[k], self.items[k][1], tone[k])
            numbers[sym[k], slot] = np.concatenate([head, topics[k]])
        return ids, numbers

    # the stocks with the most one sided news since yesterday's close
    def briefing(self, top=5):
        by_stock = {}
        for t, _, j, text in self.items:
            if t >= self.close[-2]:
                by_stock.setdefault(self.syms[j], []).append((self.read[text][1], text))

        rows = []
        for sym, read in by_stock.items():
            tones = [tone for tone, _ in read]
            strongest = max(read, key=lambda item: abs(item[0]))[1]
            rows.append((sym, len(read), float(np.mean(tones)), strongest))

        rows.sort(key=lambda row: -abs(row[2]) * np.log1p(row[1]))
        return rows[:top], sum(len(read) for read in by_stock.values())
