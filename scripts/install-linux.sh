#!/usr/bin/env bash
# Installs Barro's menu entry and scalable icon for the current user: the SVG goes to
# hicolor/scalable/apps/barro.svg and the .desktop launcher points at the binary you give it.
# Usage: scripts/install-linux.sh <path to the barro binary> [share dir, default ~/.local/share]
set -euo pipefail
cd "$(dirname "$0")/.."
exe=$(realpath "${1:?usage: install-linux.sh <path to the barro binary> [share dir]}")
share=${2:-${XDG_DATA_HOME:-$HOME/.local/share}}
install -Dm644 assets/icon/barro.svg "$share/icons/hicolor/scalable/apps/barro.svg"
mkdir -p "$share/applications"
sed "s|@EXEC@|$exe|" assets/linux/barro.desktop > "$share/applications/barro.desktop"
gtk-update-icon-cache -q -t "$share/icons/hicolor" 2>/dev/null || true
update-desktop-database -q "$share/applications" 2>/dev/null || true
echo "Installed to $share"
