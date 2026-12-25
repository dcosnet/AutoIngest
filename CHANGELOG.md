# Changelog — AutoIngest

## [3.2.0] - 2026-12-19

### Added
- Linux port in `linux/` (Rust): iced UI with toast, Settings, Branding,
  welcome wizard and device prompts; tray menu matching the Windows layout;
  SD/USB detection from `/proc/mounts` and sysfs; phones through libmtp with
  a GVfs fallback; ImageMagick 7 loaded at runtime; `install-deps.sh`
  (OscillateOS, apt, pacman), `build.sh`, desktop entry.
- Linux: without a tray (no appindicator library or no tray running), the
  toast stays on screen with Settings / Branding / Folder / Exit buttons.
- Linux: the branding preview lists any overlay it could not draw (for
  example a logo watermark with no logo file chosen).

### Fixed
- Windows and Linux: a device removed from the registry while still plugged
  in appears in "Connected but not registered" at once, and registering it
  there imports it on the next poll, even if it was ignored earlier in the
  session.
- Windows: "Ask before importing from unknown devices" is honoured; with it
  off, unknown devices are skipped without a prompt.
- Windows: the device registry and config saves are guarded by one lock, so
  the Settings window and the import thread cannot interleave writes.
- Linux: SD/USB imports found no photos (extensions were compared with and
  without the leading dot).
- Linux: phone imports read the right libmtp 1.1 structures, free every
  listing, and never write outside the staging folder.
- Linux: only removable media are offered; internal disks and eMMC are not.
- Linux: correct ImageMagick 7 enum values and `size_t` arguments; JPG
  quality, sRGB, alpha removal and progressive output match the Windows
  build. Arch/Fedora `Q16HDRI` builds load too.
- Linux: EXIF Artist / Copyright / Description are written as a real EXIF
  profile and survive in the output JPG.
- Linux: text watermarks are measured with the real font, so long store
  lines stay inside the margin.
- Linux: Exit quits at once (the tray event bridge waited forever).
- Linux: duplicates are counted as skipped, copies never replace an existing
  file, and the import folder is `~/Pictures/<date>/` (XDG Pictures dir).
- Linux: config fields missing from an older file take their defaults, and
  the `.bak` copy is kept on every save.
- Linux: the tray initial finds DejaVu Sans Bold under `/usr/share/fonts/TTF`.

### Changed
- One version everywhere: the README said 3.1 while the project file said
  3.0.0. Both are 3.2.0 now, matching the Linux crate.
- Linux: dropped the unused `rfd`, `zbus`, `async-stream` and `async-trait`
  crates; GTK 3 and libxdo are the only libraries linked at build time.
- "Skip for now" in the welcome wizard reads "Skip setup".
