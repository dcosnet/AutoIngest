#!/usr/bin/env bash
# install-deps.sh: install what AutoIngest needs to build and run on Linux.
#
#   build:     Rust (cargo), a C toolchain, pkg-config, GTK 3 and libxdo headers
#   required:  ImageMagick 7 (MagickWand, loaded at runtime), DejaVu fonts
#   optional:  libmtp (phones over USB), GVfs MTP (fallback for phones),
#              Ayatana AppIndicator (tray icon; without it the toast shows buttons)
#
# Supported: OscillateOS (sorcery), Debian/Ubuntu (apt), Arch Linux (pacman).
# Rust comes from the distribution's packages.
set -euo pipefail

as_root() {
    if [[ ${EUID} -eq 0 ]]; then "$@"; else sudo "$@"; fi
}

# One list per package manager: build, then required runtime, then optional.
SORCERY_PKGS=(rust gtk+3 xdotool imagemagick dejavu-ttf libmtp gvfs libappindicator)
APT_PKGS=(build-essential pkg-config cargo libgtk-3-dev libxdo-dev
          imagemagick fonts-dejavu-core
          mtp-tools gvfs-backends libayatana-appindicator3-1)
PACMAN_PKGS=(base-devel pkgconf rust gtk3 xdotool
             imagemagick ttf-dejavu
             libmtp gvfs-mtp libayatana-appindicator)

if command -v cast >/dev/null 2>&1; then
    echo ">> OscillateOS / sorcery detected: casting ${SORCERY_PKGS[*]}"
    as_root cast "${SORCERY_PKGS[@]}"
elif [[ -f /etc/debian_version ]]; then
    echo ">> Debian/Ubuntu detected: installing with apt"
    as_root apt-get update
    as_root apt-get install -y --no-install-recommends "${APT_PKGS[@]}"
elif [[ -f /etc/arch-release ]]; then
    echo ">> Arch Linux detected: installing with pacman"
    as_root pacman -S --needed --noconfirm "${PACMAN_PKGS[@]}"
else
    echo "!! Unknown distribution. Install by hand:"
    echo "   build:    cargo/rustc, a C compiler, pkg-config, GTK 3 and libxdo development files"
    echo "   required: ImageMagick 7 (libMagickWand-7.Q16 or Q16HDRI), DejaVu Sans fonts"
    echo "   optional: libmtp, GVfs with MTP, libayatana-appindicator3"
    exit 1
fi

# ImageMagick 6 installs cleanly but cannot be used: check for the 7.x library.
if ldconfig -p 2>/dev/null | grep -qE 'libMagickWand-7\.Q16(HDRI)?\.so'; then
    echo ">> ImageMagick 7 found."
else
    echo "!! ImageMagick 7 (libMagickWand-7) is not installed. This distribution may ship"
    echo "!! only ImageMagick 6; build ImageMagick 7 from source before running AutoIngest."
    exit 1
fi
echo ">> Done. Build with ./build.sh"
