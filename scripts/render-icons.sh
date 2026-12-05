#!/usr/bin/env bash
# Renders the release icons (barro.ico, barro.icns and a few PNGs) from assets/icon/*.svg into <out dir>
# (default target/icons). The release workflow calls this; nothing but the SVGs is committed.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo run --release --example render_icons -- "${1:-target/icons}"
