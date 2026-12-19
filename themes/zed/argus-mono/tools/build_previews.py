#!/usr/bin/env python3
"""Build the preview images committed with the repository.

Uses only the generated assets and the default Pillow bitmap font.
"""
from __future__ import annotations

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
WALLS = ROOT / "wallpapers"
APPS = ROOT / "icons" / "apps" if (ROOT / "icons" / "apps").is_dir() else ROOT / "app-icons"
PREVIEWS = ROOT / "previews"


def wallpaper_sheet():
    names = ["orbit", "monolith", "signal", "topography", "grid", "horizon"]
    tile_w, tile_h = 800, 450
    gap_x, gap_y, margin = 20, 82, 40
    width = margin * 2 + tile_w * 3 + gap_x * 2
    height = margin * 2 + (tile_h + gap_y) * 2 - gap_y
    out = Image.new("RGB", (width, height), "#101010")
    draw = ImageDraw.Draw(out)
    font = ImageFont.load_default(size=18)
    for i, name in enumerate(names):
        src = Image.open(WALLS / f"argus-mono-{name}-1920x1080.png").convert("RGB")
        tile = src.resize((tile_w, tile_h), Image.Resampling.LANCZOS)
        x = margin + (i % 3) * (tile_w + gap_x)
        y = margin + (i // 3) * (tile_h + gap_y)
        out.paste(tile, (x, y))
        draw.text((x + 2, y + tile_h + 14), f"{i + 1:02d}  {name}", font=font, fill="#C8C8C8")
    out.save(PREVIEWS / "wallpapers-contact-sheet.jpg", quality=93, optimize=True)


def app_icon(name: str, size: int) -> Image.Image:
    image = Image.open(APPS / f"{name}.ico").convert("RGBA")
    return image.resize((size, size), Image.Resampling.LANCZOS)


def desktop_mockup():
    width, height = 1920, 1080
    screen = Image.open(WALLS / "argus-mono-orbit-1920x1080.png").convert("RGBA")
    draw = ImageDraw.Draw(screen, "RGBA")
    label_font = ImageFont.load_default(size=18)

    # A quiet column of shortcuts on the left, like a real desktop.
    shortcuts = [("browser", "Browser"), ("code", "Code"), ("terminal", "Terminal"), ("folder", "Files")]
    for i, (icon, label) in enumerate(shortcuts):
        x, y = 58, 46 + i * 128
        art = app_icon(icon, 72)
        screen.paste(art, (x, y), art)
        draw.text((x + 36, y + 80), label, font=label_font, fill=(222, 222, 222, 235), anchor="mt")

    # A restrained pill-shaped dock, echoing the glass islands of rustyfiles.
    dock_items = ["folder", "browser", "message", "code", "terminal", "media", "settings"]
    icon_size, step = 52, 76
    dock_w = len(dock_items) * step + 44
    dock_h = 82
    dx, dy = (width - dock_w) // 2, height - dock_h - 26
    draw.rounded_rectangle((dx, dy, dx + dock_w, dy + dock_h), radius=34, fill=(10, 10, 10, 218), outline=(130, 130, 130, 110), width=2)
    for i, name in enumerate(dock_items):
        art = app_icon(name, icon_size)
        ix = dx + 22 + i * step + (step - icon_size) // 2
        iy = dy + (dock_h - icon_size) // 2
        screen.paste(art, (ix, iy), art)

    screen.convert("RGB").save(PREVIEWS / "desktop-mockup.jpg", quality=92, optimize=True)


def main():
    PREVIEWS.mkdir(parents=True, exist_ok=True)
    wallpaper_sheet()
    desktop_mockup()
    print("previews rebuilt")


if __name__ == "__main__":
    main()
