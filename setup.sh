#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

if ! command -v uv >/dev/null; then
    echo "installing uv (Python package manager)"
    curl -LsSf https://astral.sh/uv/install.sh | sh
    export PATH="$HOME/.local/bin:$PATH"
fi

if [ ! -e .venv ]; then
    uv venv --python 3.12 .venv
fi

if command -v nvidia-smi >/dev/null; then
    torch_index="https://download.pytorch.org/whl/cu124"
else
    torch_index="https://download.pytorch.org/whl/cpu"
fi
uv pip install --python .venv/bin/python torch --index-url "$torch_index"
uv pip install --python .venv/bin/python -r pyproject.toml

if command -v cargo >/dev/null; then
    cargo build --release --manifest-path firmamentum/Cargo.toml
else
    echo "cargo not found: install Rust from https://rustup.rs, then run ./setup.sh again"
fi

if ! grep -q ALPACA_KEY_ID .env 2>/dev/null; then
    echo "missing .env: create it with ALPACA_KEY_ID=... and ALPACA_SECRET_KEY=..."
fi

if [ ! -d data/panel ] || [ ! -d data/models ]; then
    echo "missing data/: copy it from another machine, or download and rebuild it with ./build.sh"
fi
echo "setup finished"
