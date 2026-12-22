#!/bin/bash
# Builds evoctl and installs it for the current user (PREFIX, default ~/.local).
set -euo pipefail

cd "$(dirname "$0")"
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/evoctl"

if [[ $EUID -eq 0 && $PREFIX == /root/* ]]; then
    echo "Run this without sudo. Only kmod/install.sh needs root."
    exit 1
fi

if [[ -L $BIN && $(readlink "$BIN") == *pipx* ]]; then
    echo "The old Python evoctl is installed. Remove it first:"
    echo "  pipx uninstall audient-evo"
    exit 1
fi

if ! command -v cargo &>/dev/null; then
    echo "Error: 'cargo' (Rust) is not installed. See https://rustup.rs or your package manager."
    exit 1
fi

cargo build --release --locked
TARGET="${CARGO_TARGET_DIR:-target}"

install -Dm755 "$TARGET/release/evoctl" "$BIN"
install -Dm644 assets/evoctl.svg "$PREFIX/share/icons/hicolor/scalable/apps/evoctl.svg"
install -d "$PREFIX/share/applications"
# Absolute path: desktop sessions may not have ~/.local/bin in PATH.
sed "s|@BIN@|$BIN|" assets/evoctl.desktop >"$PREFIX/share/applications/evoctl.desktop"
update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true

echo "Installed $BIN"
echo "Open \"EVO Control\" from the application menu, or run: evoctl"
