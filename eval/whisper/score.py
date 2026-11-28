#!/usr/bin/env python3
"""Word error rate of speek's engines on a whispered recording.

    score.py AUDIO --lines 1-10 [--numbered] [--af FILTERS] [--model NAME ...]

AUDIO holds sentences.txt lines A..B read in order, in any format ffmpeg reads.
--numbered: the reader said each sentence's number before it ("one we should ...").
--af: an ffmpeg audio filter chain applied before transcription, to compare
preprocessing. speek's engines run through `speekd --wav`, so this measures what
speek types; `faster-whisper-*` engines run whisper_asr.py in the venv from setup.sh.
Recordings stay outside git; only this script and the sentences are committed.
"""

import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path

SENTENCES = Path(__file__).with_name("sentences.txt")
MODELS = [
    "vosk-model-en-us-0.22",
    "vosk-model-en-us-0.42-gigaspeech",
    "sherpa-onnx-streaming-zipformer-en-2023-06-26",
    "sherpa-onnx-moonshine-base-en-quantized-2026-02-27",
    "whisper-large-v3",
    "faster-whisper-small.en",
    "faster-whisper-medium.en",
    "faster-whisper-large-v3",
]
WHISPER_PY = Path(__file__).with_name(".venv") / "bin" / "python"
WHISPER_ASR = Path(__file__).with_name("whisper_asr.py")
ONES = "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split()
TENS = {2: "twenty", 3: "thirty", 4: "forty"}


def number_words(n):
    if n < 20:
        return ONES[n]
    tens, ones = divmod(n, 10)
    return TENS[tens] + ("" if ones == 0 else " " + ONES[ones])


def words(text):
    """What speek would type: lowercase, [a-z'] only. Whisper writes numbers as
    digits; they are spelled out, as a Whisper engine in speek would have to."""
    text = re.sub(r"\d+", lambda m: number_words(int(m[0])) if int(m[0]) < 50 else " ", text)
    return re.sub(r"[^a-z' ]", " ", text.lower()).split()


def reference(first, last, numbered):
    lines = SENTENCES.read_text().splitlines()[first - 1 : last]
    if len(lines) != last - first + 1:
        raise ValueError(f"sentences.txt has no lines {first}-{last}")
    out = []
    for n, line in enumerate(lines, first):
        if numbered:
            out += number_words(n).split()
        out += words(line)
    return out


def wer(ref, hyp):
    """(substitutions + deletions + insertions) / len(ref)."""
    prev = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        cur = [i]
        for j, h in enumerate(hyp, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (r != h)))
        prev = cur
    return prev[-1] / len(ref)


def transcribe(wav, model, speekd):
    if model.startswith("faster-whisper-"):
        cmd = [str(WHISPER_PY), str(WHISPER_ASR), str(wav), model.removeprefix("faster-whisper-")]
    else:
        cmd = [speekd, "--wav", str(wav), "--model", model]
    out = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return words(out.stdout)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("audio", type=Path)
    p.add_argument("--lines", required=True, help="A-B, 1-based, inclusive")
    p.add_argument("--numbered", action="store_true")
    p.add_argument("--af", help="ffmpeg -af filter chain")
    p.add_argument("--model", action="append", help="default: all four installed engines")
    p.add_argument("--speekd", default="speekd", help="speekd binary (default: the one on PATH)")
    p.add_argument("-v", action="store_true", help="print each transcript")
    a = p.parse_args()

    first, last = map(int, a.lines.split("-"))
    ref = reference(first, last, a.numbered)
    with tempfile.TemporaryDirectory() as tmp:
        wav = Path(tmp) / "in.wav"
        cmd = ["ffmpeg", "-v", "error", "-i", str(a.audio)]
        cmd += ["-af", a.af] if a.af else []
        subprocess.run(cmd + ["-ac", "1", "-ar", "16000", "-sample_fmt", "s16", str(wav)], check=True)
        for model in a.model or MODELS:
            hyp = transcribe(wav, model, a.speekd)
            print(f"{wer(ref, hyp):6.1%}  {model}")
            if a.v:
                print("        " + " ".join(hyp), file=sys.stderr)


if __name__ == "__main__":
    main()
