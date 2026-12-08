import functools
import json
import pickle

import lightgbm as lgb
import numpy as np

from .features import LABELS, NAMES

SLOT = 3  # the decision bar
CLIP = 0.10  # targets are clipped at +/- 10% so no single day dominates the fit
FIRST_DAY = 20190201
LIVE_SEEDS = 6

MODEL_PATH = "data/models/live_model.pkl"
PARAMS = dict(
    n_estimators=500,
    learning_rate=0.03,
    num_leaves=7,
    min_child_samples=300,
    subsample=0.7,
    subsample_freq=1,
    colsample_bytree=0.5,
    reg_lambda=10.0,
    objective="regression",
    verbose=-1,
    n_jobs=16,
)

def with_ranks(x, ok):
    ranks = np.zeros_like(x)
    n = int(ok.sum())
    if n > 20:
        ranks[ok] = x[ok].argsort(0).argsort(0).astype(np.float32) / (n - 1) - 0.5
    return np.concatenate([x, ranks], -1)


class Dataset:

    def __init__(self, source):
        folder = "data/panel/openfeat" + ("_iex" if source == "iex" else "")
        meta = json.load(open(f"{folder}/meta.json"))
        self.dates = np.array(meta["dates"])
        self.syms = meta["syms"]
        self.vol = np.load(f"{folder}/dvol.npy")
        raw = np.asarray(np.load(f"{folder}/X.npy", mmap_mode="r")[:, SLOT], dtype=np.float32)
        ret = np.asarray(np.load(f"{folder}/y_next_open.npy", mmap_mode="r")[:, SLOT], np.float64)
        valid = np.asarray(np.load(f"{folder}/valid.npy", mmap_mode="r")[:, SLOT])
        self.ok = valid & np.isfinite(ret) & np.isfinite(raw).all(-1)

        # log return from the entry to the next morning's opening price
        self.ret = np.where(self.ok, ret, 0.0)
        self.x = np.stack([with_ranks(raw[d], self.ok[d]) for d in range(len(raw))])
        self.target = np.zeros_like(self.ret)

        for d in range(len(raw)):
            m = self.ok[d]
            if m.sum() > 20:
                # in percent against the day's median stoc
                excess = self.ret[d, m] - np.median(self.ret[d, m])
                self.target[d, m] = np.clip(excess, -CLIP, CLIP) * 100

def fit(datasets, days, seeds):
    x = np.concatenate([d.x[days][d.ok[days]] for d in datasets])
    y = np.concatenate([d.target[days][d.ok[days]] for d in datasets])
    return [lgb.LGBMRegressor(random_state=seed, **PARAMS).fit(x, y) for seed in seeds]

def predict(models, x):
    return sum(m.predict(x) for m in models) / len(models)

def live_inputs(x, ok):
    idx = np.nonzero(ok)[0]
    return idx, with_ranks(x, ok)[idx]

def votes(models, matrix):
    return np.stack([m.predict(matrix) for m in models])

def contributions(models, row):
    parts = np.mean([m.predict(row[None], pred_contrib=True)[0] for m in models], 0)
    per_input = parts[: len(NAMES)] + parts[len(NAMES) : -1]
    largest = np.argsort(-np.abs(per_input))
    return [(LABELS[NAMES[k]], float(per_input[k])) for k in largest], float(parts[-1])

@functools.cache
def leaf_values(booster):
    info = booster.dump_model()["tree_info"]
    table = np.zeros((len(info), max(tree["num_leaves"] for tree in info)))

    for i, tree in enumerate(info):
        nodes = [tree["tree_structure"]]
        while nodes:
            node = nodes.pop()
            if "leaf_value" in node:
                table[i, node.get("leaf_index", 0)] = node["leaf_value"]
            else:
                nodes += [node["left_child"], node["right_child"]]
    return table

def growth(models, row, every=25):
    scores = []
    for m in models:
        leaves = m.booster_.predict(row[None], pred_leaf=True)[0]
        running = np.cumsum(leaf_values(m.booster_)[np.arange(len(leaves)), leaves])
        scores.append([float(score) for score in running[every - 1 :: every]])
    return scores


def main():
    datasets = [Dataset("iex"), Dataset("sip")]
    dates = datasets[0].dates
    days = np.nonzero(dates >= FIRST_DAY)[0]
    models = fit(datasets, days, range(LIVE_SEEDS))
    saved = dict(models=models, trained_through=int(dates[days].max()))

    pickle.dump(saved, open(MODEL_PATH, "wb"))
    print(f"saved {len(models)} models fitted through {saved['trained_through']}: {MODEL_PATH}")


if __name__ == "__main__":
    main()
