#!/usr/bin/env bash
# build.sh: build AutoIngest for Linux.
# Output: target/release/autoingest
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
    echo "!! cargo not found. Run ./install-deps.sh, or install Rust from your"
    echo "!! distribution's packages."
    exit 1
fi

# GTK 3 and libxdo are linked at build time; everything else is loaded at runtime.
if ! pkg-config --exists gtk+-3.0 2>/dev/null; then
    echo "!! GTK 3 development files not found. Run ./install-deps.sh first."
    exit 1
fi
if ! ldconfig -p 2>/dev/null | grep -qE 'libMagickWand-7\.Q16(HDRI)?\.so'; then
    echo "!! ImageMagick 7 not found. The build continues, but AutoIngest cannot"
    echo "!! convert photos until it is installed."
fi

echo ">> Building autoingest (release)"
cargo build --release

cat <<EOF

>> Build complete.
   Binary:     $(pwd)/target/release/autoingest
   Run it:     ./target/release/autoingest
   Autostart:  turn on "Start with Linux" in the tray menu. AutoIngest copies
               itself to ~/.local/share/autoingest/ and writes
               ~/.config/autostart/autoingest.desktop.
EOF
