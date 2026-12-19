# Argus Mono

A monochrome theme pack for rustyfiles: near-black graphite surfaces, soft white line work, a matching icon family, generic application symbols and procedural wallpapers. Everything here is original, drawn by the scripts in `tools/`, and MIT licensed.

## Colours

`theme.toml` holds a 21-colour `[dark]` palette — the primary design — and its 21-colour paper-grey `[light]` counterpart for Light mode.

| | Dark | Light |
| --- | --- | --- |
| Window | `#090909` | `#F2F2F2` |
| Card | `#181818` | `#FFFFFF` |
| Text | `#F4F4F4` | `#0E0E0E` |
| Secondary text | `#C2C2C2` | `#3C3C3C` |
| Accent | `#E4E4E4` | `#1C1C1C` |
| Accent text | `#101010` | `#F7F7F7` |

The dark side is meant for **Settings → Appearance → Background material → Solid**, where the palette shows exactly as written; Mica and HyperGlass keep their translucency.

## What is in this folder

| Path | Contents |
| --- | --- |
| `theme.toml` | the `[dark]` and `[light]` palettes |
| `icons/` | 90 PNG icons (256×256): `folder`, `file` and 88 file extensions, with an original block-stencil alphabet for labels. `exe` and `lnk` are intentionally absent: rustyfiles puts a theme picture for an extension ahead of a program's or shortcut's own icon, so those two would turn every shortcut and executable into one generic sheet |
| `app-icons/` | 46 generic multi-resolution `.ico` symbols (16–256 px) for shortcuts; assign them per shortcut under Properties → Shortcut → Change Icon… |
| `wallpapers/` | 6 designs (Orbit, Monolith, Signal, Topography, Grid, Horizon) × 3 sizes (1920×1080, 2560×1440, 3840×2160), lossless grayscale PNG; the left third stays low-contrast so desktop labels remain readable |
| `previews/` | desktop mockup, wallpaper contact sheet and icon sheets |
| `tools/` | generators (`build_icons.py`, `build_wallpapers.py`, `build_previews.py`) and Windows helpers (`install-theme.ps1`, `set-wallpaper.ps1`) |
| `LICENSE` | MIT |
| `SOURCE.txt` | origin note |

## Install

The Add-ons → Themes entry installs `theme.toml` only. To use the icons together with the palette, copy `theme.toml` and `icons/` into `%APPDATA%\rustyfiles\themes\argus-mono` (or copy this whole folder there) and pick the theme in **Settings → Appearance → Theme folder**. On Windows the helper does the copy:

```powershell
powershell -ExecutionPolicy Bypass -File .\tools\install-theme.ps1 -Activate
```

`-Activate` backs up `settings.toml` and sets `theme_folder = "Argus Mono"`, `backdrop = "solid"` and `accent_color = "#E4E4E4"`; without it the theme is only copied. Restart rustyfiles fully (`Ctrl+Alt+Shift+R`) if it was already running.

Wallpapers are applied through Windows personalisation, or from PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File .\tools\set-wallpaper.ps1 -Style Orbit -Size 1920x1080
```

## Rebuild

```powershell
python -m pip install -r requirements.txt
python tools\build_icons.py
python tools\build_wallpapers.py --out wallpapers
python tools\build_previews.py
```

Outputs are deterministic; no network access is used. The scripts detect this flat theme-folder layout as well as the standalone pack layout.
