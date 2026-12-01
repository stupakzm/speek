#!/usr/bin/env bash
# Install speek into $PREFIX (default /usr/local), owned by root:
#   $PREFIX/bin/speek, $PREFIX/bin/speekd, $PREFIX/lib/speek/libvosk.so
# Usage: ./install.sh [install|uninstall]
#
# Root-owned because uictld binds the client name `speek` to speekd's path
# (exe= in /etc/uictl/clients) and refuses it to a peer running code the
# user could write: a speekd or libvosk.so in a directory of yours would be
# refused, and rightly, since any of your processes could replace them.
# Builds as you; only the copy runs under sudo.
set -euo pipefail

PREFIX="${PREFIX:-/usr/local}"
cd "$(dirname "$0")"
AS_ROOT=sudo
[ "$(id -u)" = 0 ] && AS_ROOT=

case "${1:-install}" in
  install)
    ./fetch-vendor.sh
    cargo build --release
    $AS_ROOT install -Dm755 -o root -g root target/release/speek  "$PREFIX/bin/speek"
    $AS_ROOT install -Dm755 -o root -g root target/release/speekd "$PREFIX/bin/speekd"
    $AS_ROOT install -Dm755 -o root -g root vendor/libvosk.so     "$PREFIX/lib/speek/libvosk.so"
    echo "installed to $PREFIX"
    if [ -e "$HOME/.local/bin/speekd" ] && [ "$PREFIX" != "$HOME/.local" ]; then
      echo "note: an older install in ~/.local comes first on PATH, and uictld refuses"
      echo "      its speekd; remove it with: PREFIX=~/.local ./install.sh uninstall"
    fi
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
    for f in "$PREFIX/bin/speek" "$PREFIX/bin/speekd" "$PREFIX/lib/speek/libvosk.so"; do
      [ -e "$f" ] || continue
      if [ -O "$f" ]; then rm -f "$f"; else $AS_ROOT rm -f "$f"; fi
    done
    if [ -d "$PREFIX/lib/speek" ]; then
      if [ -O "$PREFIX/lib/speek" ]; then rmdir "$PREFIX/lib/speek"; else $AS_ROOT rmdir "$PREFIX/lib/speek"; fi
    fi
    echo "removed from $PREFIX (config and models were left alone)"
    ;;
  *)
    echo "usage: $0 [install|uninstall]" >&2
    exit 2
    ;;
esac
