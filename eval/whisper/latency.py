#!/usr/bin/env python3
"""How long after a word is spoken speek types it.

    latency.py AUDIO [--model NAME] [--speekd BIN]

Plays AUDIO into `speekd --wav --realtime -v` (at speaking pace, so decode time
counts) and reads the time each word was typed. When each word was spoken comes
from faster-whisper large-v3 word timestamps on the same audio (about +-0.2 s).
Typed and spoken words are aligned; lag is typed time minus spoken end time, over
the words that match. Needs the venv from setup.sh.
"""

import argparse
import difflib
import re
import statistics
import subprocess
import tempfile
from pathlib import Path

from score import WHISPER_ASR, WHISPER_PY, words

TYPED = re.compile(r"^\[typed\]\s+([\d.]+)s (\S+)$")


def spoken(wav):
    """(end seconds, word) per word, normalised the way speek types."""
    out = subprocess.run([str(WHISPER_PY), str(WHISPER_ASR), str(wav), "large-v3", "--words"],
                         capture_output=True, text=True, check=True).stdout
    timed = []
    for line in out.splitlines():
        end, raw = line.split("\t", 1)
        timed += [(float(end), w) for w in words(raw)]
    return timed


def typed(wav, model, speekd):
    err = subprocess.run([speekd, "-v", "--realtime", "--wav", str(wav), "--model", model],
                         capture_output=True, text=True, check=True).stderr
    return [(float(m[1]), m[2]) for m in map(TYPED.match, err.splitlines()) if m]


def lags(said, got):
    """Typed time minus spoken end, for words both sides agree on."""
    match = difflib.SequenceMatcher(a=[w for _, w in said], b=[w for _, w in got], autojunk=False)
    return [got[j + k][0] - said[i + k][0]
            for i, j, n in match.get_matching_blocks() for k in range(n)]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("audio", type=Path)
    p.add_argument("--model", default="whisper-large-v3")
    p.add_argument("--speekd", default="speekd")
    a = p.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        wav = Path(tmp) / "in.wav"
        subprocess.run(["ffmpeg", "-v", "error", "-i", str(a.audio), "-ac", "1", "-ar", "16000",
                        "-sample_fmt", "s16", str(wav)], check=True)
        said, got = spoken(wav), typed(wav, a.model, a.speekd)
    lag = sorted(lags(said, got))
    if not lag:
        raise SystemExit("no typed word matches the spoken words")
    p90 = lag[int(0.9 * (len(lag) - 1))]
    print(f"lag median {statistics.median(lag):.2f}s  p90 {p90:.2f}s  max {lag[-1]:.2f}s  "
          f"({len(lag)} of {len(said)} spoken words matched)  {a.model}")


if __name__ == "__main__":
    main()
