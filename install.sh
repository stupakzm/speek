#!/usr/bin/env bash
# Install speek into $PREFIX (default ~/.local):
#   $PREFIX/bin/speek, $PREFIX/bin/speekd, $PREFIX/lib/speek/libvosk.so
# Usage: ./install.sh [install|uninstall]
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
cd "$(dirname "$0")"

case "${1:-install}" in
  install)
    ./fetch-vendor.sh
    cargo build --release
    install -Dm755 target/release/speek  "$PREFIX/bin/speek"
    install -Dm755 target/release/speekd "$PREFIX/bin/speekd"
    install -Dm755 vendor/libvosk.so     "$PREFIX/lib/speek/libvosk.so"
    echo "installed to $PREFIX"
    case ":$PATH:" in
      *":$PREFIX/bin:"*) ;;
      *) echo "note: $PREFIX/bin is not on your PATH" ;;
    esac
    echo "next: speek            # start the daemon"
    echo "      speek autostart on"
    ;;
  uninstall)
    # Only touch login/portal files that point at THIS prefix's binary, so
    # removing one install never breaks another.
    points_here() { grep -qs "^Exec=$PREFIX/bin/speek\$" "$1"; }
    autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/speek.desktop"
    portal="${XDG_DATA_HOME:-$HOME/.local/share}/applications/dev.speek.Speek.desktop"
    if points_here "$autostart"; then rm -f "$autostart"; echo "autostart turned off"; fi
    if points_here "$portal"; then rm -f "$portal"; fi
    rm -f "$PREFIX/bin/speek" "$PREFIX/bin/speekd" "$PREFIX/lib/speek/libvosk.so"
    rmdir "$PREFIX/lib/speek" 2>/dev/null || true
    echo "removed from $PREFIX (config and models were left alone)"
    ;;
  *)
    echo "usage: $0 [install|uninstall]" >&2
    exit 2
    ;;
esac
