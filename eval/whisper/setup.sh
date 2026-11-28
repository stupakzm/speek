#!/usr/bin/env bash
# Venv for the whisper-* engines in score.py: faster-whisper on CUDA (eval/whisper/.venv,
# gitignored). Models download on first use into ~/.cache/huggingface.
set -euo pipefail
cd "$(dirname "$0")"
[ -d .venv ] || python3 -m venv .venv
.venv/bin/pip install -q --upgrade pip
.venv/bin/pip install -q faster-whisper==1.2.1 ctranslate2==4.9.1 \
    nvidia-cublas-cu12==12.9.3.13 nvidia-cudnn-cu12==9.28.1.4
