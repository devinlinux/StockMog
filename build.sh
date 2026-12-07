#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

python=.venv/bin/python
mkdir -p data/models

#  downloads take several hours
$python -m util.download.download panel    # 5 minute bars since 2019
$python -m util.download.download iex      # what the live model will see
$python -m util.download.download news     # data/news/unified.parquet

#  training sets, both models, validation, and figures
$python -m ultrathink.features             # data/panel/openfeat and openfeat_iex
$python -m ultrathink.trees                # the trading model
$python -m ultrathink.train                # the adviser
$python -m ultrathink.validate             # data/models/validation.json
$python -m util.figures.figures            # data/figures/*.png
