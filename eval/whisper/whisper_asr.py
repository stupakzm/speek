"""Transcribe a WAV with an OpenAI Whisper model (faster-whisper) and print the text.

    .venv/bin/python whisper_asr.py WAV MODEL [--words]   MODEL: small.en, medium.en, large-v3, ...

--words prints "END_SECONDS<TAB>WORD" per word instead of the text (latency.py).

Run by score.py for its `faster-whisper-*` engines; needs the venv from setup.sh.
"""

import ctypes
import sys
import wave
from pathlib import Path

import numpy as np
import nvidia.cublas
import nvidia.cudnn

# ctranslate2 dlopens cuBLAS and cuDNN by soname; the pip wheels put them where the
# loader does not look, so load them by full path first.
for pkg in (nvidia.cublas, nvidia.cudnn):
    for lib in sorted((Path(pkg.__path__[0]) / "lib").glob("lib*.so*")):
        ctypes.CDLL(str(lib), mode=ctypes.RTLD_GLOBAL)

from faster_whisper import WhisperModel  # noqa: E402


def main():
    wav, name = sys.argv[1], sys.argv[2]
    timed = sys.argv[3:] == ["--words"]
    with wave.open(wav) as w:
        if (w.getframerate(), w.getnchannels(), w.getsampwidth()) != (16000, 1, 2):
            raise ValueError(f"{wav}: need 16 kHz mono 16-bit")
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16)
    model = WhisperModel(name, device="cuda", compute_type="float16")
    # Samples, not the path: faster-whisper's file decoder breaks on current PyAV.
    # No conditioning on earlier windows: on long recordings it made large-v3 repeat
    # and renumber sentences, and speek decodes each phrase on its own anyway.
    # No vad_filter: Silero VAD drops whispered speech entirely.
    segments, _ = model.transcribe(pcm.astype(np.float32) / 32768, language="en", beam_size=5,
                                   condition_on_previous_text=False, word_timestamps=timed)
    if timed:
        for seg in segments:
            for w in seg.words:
                print(f"{w.end:.2f}\t{w.word.strip()}")
    else:
        print(" ".join(s.text.strip() for s in segments))


if __name__ == "__main__":
    main()
