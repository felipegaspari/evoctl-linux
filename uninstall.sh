#!/bin/bash
# Removes what install.sh installed. Presets in ~/.config/audient-evo-py are kept.
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
rm -fv "$PREFIX/bin/evoctl" \
    "$PREFIX/share/applications/evoctl.desktop" \
    "$PREFIX/share/icons/hicolor/scalable/apps/evoctl.svg"
