#!/usr/bin/env bash
# Download the native libraries the build links against into vendor/:
#   vendor/libvosk.so                       (Vosk 0.3.45, linked dynamically)
#   vendor/sherpa/sherpa-onnx-*-static-lib  (sherpa-onnx 1.13.6, linked statically)
# They are not in git (47 MB of third-party binaries). Files already present
# with the right checksum are kept, so this is safe to run before every build.
set -euo pipefail
cd "$(dirname "$0")"

VOSK_URL=https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-linux-x86_64-0.3.45.zip
VOSK_SO_SHA=85c4654de3acdeb99abab86eeb2a6e603927d37089597c0fcc33d8638dc2ccaf
SHERPA_URL=https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.6/sherpa-onnx-v1.13.6-linux-x64-static-lib.tar.bz2
SHERPA_SHA=fe4968c3cd2ad3dfd1ea925500e5542aef70dd7119847257ffde95d6260cd629

ok() { [ -f "$1" ] && echo "$2  $1" | sha256sum -c --status; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p vendor/sherpa

if ! ok vendor/libvosk.so "$VOSK_SO_SHA"; then
  curl -fSL -o "$tmp/vosk.zip" "$VOSK_URL"
  unzip -q -j "$tmp/vosk.zip" '*/libvosk.so' -d "$tmp"
  echo "$VOSK_SO_SHA  $tmp/libvosk.so" | sha256sum -c --quiet
  mv "$tmp/libvosk.so" vendor/libvosk.so
fi

sherpa=vendor/sherpa/${SHERPA_URL##*/}
if ! ok "$sherpa" "$SHERPA_SHA"; then
  curl -fSL -o "$tmp/sherpa.tar.bz2" "$SHERPA_URL"
  echo "$SHERPA_SHA  $tmp/sherpa.tar.bz2" | sha256sum -c --quiet
  mv "$tmp/sherpa.tar.bz2" "$sherpa"
fi
echo "vendor/ ready"
