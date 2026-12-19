#!/usr/bin/env python3
"""Build the original Argus Mono icon family without system fonts or stock art.

Outputs (the layout is detected from --root, default the repository root):
  theme/Argus Mono/icons/<ext>.png   (pack layout) or icons/<ext>.png   (flat theme folder):
      256 px monochrome file and folder icons
  icons/apps/<name>.ico              (pack layout) or app-icons/<name>.ico (flat):
      multi-resolution generic application icons
  previews/file-icons.png            contact sheet
  previews/app-icons.png             contact sheet
"""
from __future__ import annotations

import argparse
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

R = 512          # design space
SS = 3           # supersampling for anti-aliased raster output
DIM = R * SS
WHITE = "#F4F4F4"
INK = "#111111"
MID = "#8B8B8B"
PAPER = "#F4F4F4"
FOLD = "#7C7C7C"


def xy(points):
    return [(x * SS, y * SS) for x, y in points]


def rounded(d, box, radius, fill=None, outline=None, width=0):
    d.rounded_rectangle(tuple(v * SS for v in box), radius * SS, fill, outline, int(width * SS))


def line(d, pts, fill=WHITE, width=26):
    pts = xy(pts)
    w = int(width * SS)
    d.line(pts, fill, w, joint="curve")
    r = w / 2.0
    for x, y in (pts[0], pts[-1]):
        d.ellipse((x - r, y - r, x + r, y + r), fill=fill)


def poly(d, pts, fill=WHITE):
    d.polygon(xy(pts), fill=fill)


def circ(d, cx, cy, radius, fill=None, outline=None, width=0):
    d.ellipse(tuple(v * SS for v in (cx - radius, cy - radius, cx + radius, cy + radius)), fill, outline, int(width * SS))


def arc(d, cx, cy, radius, start, end, fill=WHITE, width=24):
    d.arc(tuple(v * SS for v in (cx - radius, cy - radius, cx + radius, cy + radius)), start, end, fill, int(width * SS))


def finish(img, size=256):
    return img.resize((size, size), Image.Resampling.LANCZOS)


# --- original 5x7 stencil letters, built from filled blocks -----------------
FONT = {
    "A": ("01110", "10001", "10001", "11111", "10001", "10001", "10001"),
    "B": ("11110", "10001", "10001", "11110", "10001", "10001", "11110"),
    "C": ("01110", "10001", "10000", "10000", "10000", "10001", "01110"),
    "D": ("11110", "10001", "10001", "10001", "10001", "10001", "11110"),
    "E": ("11111", "10000", "10000", "11110", "10000", "10000", "11111"),
    "F": ("11111", "10000", "10000", "11110", "10000", "10000", "10000"),
    "G": ("01110", "10001", "10000", "10111", "10001", "10001", "01111"),
    "H": ("10001", "10001", "10001", "11111", "10001", "10001", "10001"),
    "I": ("11111", "00100", "00100", "00100", "00100", "00100", "11111"),
    "J": ("00111", "00010", "00010", "00010", "00010", "10010", "01100"),
    "K": ("10001", "10010", "10100", "11000", "10100", "10010", "10001"),
    "L": ("10000", "10000", "10000", "10000", "10000", "10000", "11111"),
    "M": ("10001", "11011", "10101", "10101", "10001", "10001", "10001"),
    "N": ("10001", "11001", "10101", "10011", "10001", "10001", "10001"),
    "O": ("01110", "10001", "10001", "10001", "10001", "10001", "01110"),
    "P": ("11110", "10001", "10001", "11110", "10000", "10000", "10000"),
    "Q": ("01110", "10001", "10001", "10001", "10101", "10010", "01101"),
    "R": ("11110", "10001", "10001", "11110", "10100", "10010", "10001"),
    "S": ("01111", "10000", "10000", "01110", "00001", "00001", "11110"),
    "T": ("11111", "00100", "00100", "00100", "00100", "00100", "00100"),
    "U": ("10001", "10001", "10001", "10001", "10001", "10001", "01110"),
    "V": ("10001", "10001", "10001", "10001", "10001", "01010", "00100"),
    "W": ("10001", "10001", "10001", "10101", "10101", "10101", "01010"),
    "X": ("10001", "10001", "01010", "00100", "01010", "10001", "10001"),
    "Y": ("10001", "10001", "01010", "00100", "00100", "00100", "00100"),
    "Z": ("11111", "00001", "00010", "00100", "01000", "10000", "11111"),
    "0": ("01110", "10001", "10011", "10101", "11001", "10001", "01110"),
    "1": ("00100", "01100", "00100", "00100", "00100", "00100", "01110"),
    "2": ("01110", "10001", "00001", "00010", "00100", "01000", "11111"),
    "3": ("11110", "00001", "00001", "01110", "00001", "00001", "11110"),
    "4": ("00010", "00110", "01010", "10010", "11111", "00010", "00010"),
    "5": ("11111", "10000", "11110", "00001", "00001", "10001", "01110"),
    "6": ("00110", "01000", "10000", "11110", "10001", "10001", "01110"),
    "7": ("11111", "00001", "00010", "00100", "01000", "01000", "01000"),
    "8": ("01110", "10001", "10001", "01110", "10001", "10001", "01110"),
    "9": ("01110", "10001", "10001", "01111", "00001", "00010", "01100"),
}


def stencil_label(d, text, y=374, cell=10, gap=2, fill=INK):
    text = text.upper()[:4]
    width = len(text) * 5 * cell + (len(text) - 1) * gap * cell
    x0 = (R - width) / 2
    for i, ch in enumerate(text):
        glyph = FONT[ch]
        ox = x0 + i * (5 + gap) * cell
        for ry, row in enumerate(glyph):
            for rx, bit in enumerate(row):
                if bit == "1":
                    x = ox + rx * cell
                    yy = y + ry * cell
                    # A tiny inset gives the blocks a stamped, stencil feel.
                    d.rounded_rectangle(
                        ((x + 0.8) * SS, (yy + 0.8) * SS, (x + cell - 0.8) * SS, (yy + cell - 0.8) * SS),
                        radius=1.4 * SS,
                        fill=fill,
                    )


# --- file pictograms (ink on a white sheet) ---------------------------------
def pic_lines(d):
    for y, x1, w in ((152, 146, 220), (204, 146, 220), (256, 146, 152)):
        rounded(d, (x1, y - 10, x1 + w, y + 10), 10, fill=INK)


def pic_text(d):
    pic_lines(d)
    rounded(d, (316, 276, 366, 308), 8, fill=MID)


def pic_bookmark(d):
    poly(d, [(218, 112), (294, 112), (294, 278), (256, 246), (218, 278)], INK)


def pic_book(d):
    line(d, [(256, 146), (256, 282)], INK, 16)
    line(d, [(256, 148), (160, 124), (160, 270), (256, 292)], INK, 18)
    line(d, [(256, 148), (352, 124), (352, 270), (256, 292)], INK, 18)
    line(d, [(186, 164), (230, 176)], MID, 11)
    line(d, [(282, 176), (326, 164)], MID, 11)


def pic_table(d):
    rounded(d, (142, 118, 370, 294), 16, outline=INK, width=16)
    line(d, [(256, 122), (256, 290)], INK, 14)
    line(d, [(146, 206), (366, 206)], INK, 14)
    rounded(d, (154, 136, 188, 148), 4, fill=INK)
    rounded(d, (274, 136, 332, 148), 4, fill=INK)


def pic_slides(d):
    rounded(d, (126, 120, 386, 286), 20, outline=INK, width=16)
    for x, top in ((172, 232), (226, 190), (280, 160), (334, 212)):
        rounded(d, (x, top, x + 28, 264), 5, fill=INK)
    line(d, [(256, 286), (256, 312)], INK, 14)


def pic_archive(d):
    line(d, [(256, 114), (256, 288)], INK, 16)
    for i, y in enumerate(range(132, 288, 28)):
        if i % 2 == 0:
            rounded(d, (220, y, 252, y + 14), 4, fill=INK)
        else:
            rounded(d, (260, y, 292, y + 14), 4, fill=INK)


def pic_image(d):
    rounded(d, (134, 118, 378, 300), 22, outline=INK, width=16)
    circ(d, 318, 172, 20, fill=INK)
    line(d, [(158, 268), (224, 190), (273, 242), (301, 214), (354, 268)], INK, 20)


def pic_audio(d):
    line(d, [(218, 258), (218, 144)], INK, 18)
    line(d, [(218, 144), (322, 122)], INK, 18)
    line(d, [(322, 122), (322, 228)], INK, 18)
    poly(d, [(206, 144), (334, 118), (334, 156), (206, 182)], INK)
    circ(d, 190, 262, 32, fill=INK)
    circ(d, 294, 236, 32, fill=INK)


def pic_video(d):
    rounded(d, (132, 118, 380, 294), 24, outline=INK, width=16)
    poly(d, [(224, 160), (224, 252), (306, 206)], INK)


def pic_code(d):
    line(d, [(206, 136), (140, 206), (206, 276)], INK, 20)
    line(d, [(306, 136), (372, 206), (306, 276)], INK, 20)
    line(d, [(284, 124), (228, 288)], MID, 16)


def pic_terminal(d):
    line(d, [(148, 142), (212, 206), (148, 270)], INK, 26)
    line(d, [(246, 270), (346, 270)], INK, 24)


def pic_sliders(d):
    for y, kx in ((152, 318), (208, 188), (264, 284)):
        line(d, [(146, y), (366, y)], INK, 14)
        circ(d, kx, y, 22, fill=INK)
        circ(d, kx, y, 8, fill=PAPER)


def pic_database(d):
    rounded(d, (160, 114, 352, 166), 26, fill=None, outline=INK, width=16)
    line(d, [(160, 140), (160, 264)], INK, 16)
    line(d, [(352, 140), (352, 264)], INK, 16)
    arc(d, 256, 180, 96, 0, 180, INK, 15)
    arc(d, 256, 264, 96, 0, 180, INK, 15)


def pic_package(d):
    pts = [(256, 108), (372, 170), (372, 290), (256, 354), (140, 290), (140, 170)]
    line(d, pts + [pts[0]], INK, 18)
    line(d, [(256, 108), (256, 226), (372, 290)], INK, 16)
    line(d, [(256, 226), (140, 290)], INK, 16)


def pic_disc(d):
    circ(d, 256, 208, 88, outline=INK, width=18)
    circ(d, 256, 208, 26, outline=INK, width=14)
    arc(d, 256, 208, 60, 196, 260, MID, 10)


def pic_download(d):
    line(d, [(256, 116), (256, 264)], INK, 26)
    line(d, [(188, 206), (256, 270), (324, 206)], INK, 24)
    line(d, [(152, 296), (360, 296)], INK, 18)


# --- app icon pictograms (light on a dark rounded square) --------------------
def mark_terminal(d):
    line(d, [(152, 154), (242, 256), (152, 358)], width=36)
    line(d, [(286, 358), (384, 358)], width=34)


def mark_code(d):
    line(d, [(214, 148), (132, 256), (214, 364)], width=27)
    line(d, [(298, 148), (380, 256), (298, 364)], width=27)
    line(d, [(294, 128), (218, 384)], MID, 22)


def mark_browser(d):
    circ(d, 256, 256, 148, outline=WHITE, width=24)
    circ(d, 256, 256, 76, outline=WHITE, width=20)
    line(d, [(108, 256), (404, 256)], width=20)
    line(d, [(256, 108), (256, 404)], width=18)


def mark_message(d):
    rounded(d, (92, 122, 420, 338), 58, outline=WHITE, width=25)
    line(d, [(168, 338), (140, 416), (250, 338)], width=24)
    for x in (196, 256, 316):
        circ(d, x, 230, 15, fill=WHITE)


def mark_shield(d, check=False):
    pts = [(256, 80), (398, 128), (390, 294), (356, 372), (256, 440), (156, 372), (122, 294), (114, 128)]
    line(d, pts + [pts[0]], width=25)
    if check:
        line(d, [(184, 252), (236, 306), (334, 196)], width=30)
    else:
        line(d, [(256, 116), (256, 398)], MID, 14)


def mark_lock(d):
    rounded(d, (124, 236, 388, 442), 38, outline=WHITE, width=25)
    arc(d, 256, 236, 88, 180, 360, WHITE, 25)
    line(d, [(168, 236), (168, 242)], width=25)
    line(d, [(344, 236), (344, 242)], width=25)
    circ(d, 256, 322, 24, fill=WHITE)
    line(d, [(256, 334), (256, 380)], width=24)


def mark_key(d):
    circ(d, 174, 256, 76, outline=WHITE, width=26)
    line(d, [(250, 256), (432, 256)], width=28)
    line(d, [(348, 256), (348, 316)], width=25)
    line(d, [(400, 256), (400, 300)], width=25)


def mark_download(d):
    line(d, [(256, 96), (256, 312)], width=34)
    line(d, [(162, 230), (256, 326), (350, 230)], width=31)
    line(d, [(118, 364), (118, 424), (394, 424), (394, 364)], width=30)


def mark_archive(d):
    rounded(d, (124, 126, 388, 408), 30, outline=WHITE, width=25)
    line(d, [(124, 202), (388, 202)], width=23)
    rounded(d, (218, 154, 294, 184), 12, outline=WHITE, width=18)
    line(d, [(256, 232), (256, 356)], width=21)
    for y in (250, 292, 334):
        rounded(d, (226, y, 286, y + 10), 4, fill=WHITE)


def mark_package(d):
    pts = [(256, 86), (402, 168), (402, 340), (256, 424), (110, 340), (110, 168)]
    line(d, pts + [pts[0]], width=25)
    line(d, [(256, 86), (256, 250), (402, 340)], width=23)
    line(d, [(256, 250), (110, 340)], width=23)


def mark_media(d):
    rounded(d, (90, 128, 422, 384), 46, outline=WHITE, width=25)
    poly(d, [(220, 186), (220, 326), (338, 256)])


def mark_music(d):
    line(d, [(222, 332), (222, 144)], width=25)
    line(d, [(352, 310), (352, 120)], width=25)
    poly(d, [(222, 144), (352, 120), (352, 172), (222, 196)])
    circ(d, 184, 338, 42, fill=WHITE)
    circ(d, 314, 314, 42, fill=WHITE)


def mark_image(d):
    rounded(d, (90, 118, 422, 394), 42, outline=WHITE, width=25)
    circ(d, 334, 188, 25, fill=WHITE)
    line(d, [(128, 354), (216, 240), (280, 318), (320, 278), (384, 350)], width=27)


def mark_document(d):
    pts = [(142, 90), (312, 90), (380, 158), (380, 422), (142, 422)]
    line(d, pts + [pts[0]], width=24)
    line(d, [(310, 94), (310, 160), (376, 160)], width=22)
    for y, w in ((240, 150), (296, 150), (352, 108)):
        line(d, [(178, y), (178 + w, y)], width=21)


def mark_pdf(d):
    mark_document(d)
    poly(d, [(200, 212), (236, 212), (236, 292), (218, 276), (200, 292)], INK)
    line(d, [(284, 242), (342, 242)], width=18)
    line(d, [(284, 286), (330, 286)], width=18)


def mark_table(d):
    rounded(d, (104, 108, 408, 404), 36, outline=WHITE, width=25)
    line(d, [(256, 114), (256, 400)], width=21)
    line(d, [(110, 206), (402, 206)], width=21)
    line(d, [(110, 304), (402, 304)], width=21)


def mark_presentation(d):
    rounded(d, (92, 108, 420, 334), 40, outline=WHITE, width=25)
    line(d, [(256, 334), (256, 404)], width=24)
    line(d, [(184, 410), (328, 410)], width=24)
    for x, top in ((170, 230), (228, 186), (286, 214), (344, 158)):
        line(d, [(x, 302), (x, top)], width=23)


def mark_folder(d):
    pts = [(92, 184), (92, 126), (216, 126), (246, 178), (420, 178), (420, 398), (92, 398)]
    line(d, pts + [pts[0]], width=26)
    line(d, [(310, 330), (364, 330)], width=22)


def mark_files(d):
    rounded(d, (198, 94, 396, 366), 26, outline=WHITE, width=23)
    rounded(d, (110, 146, 358, 430), 28, fill=INK, outline=WHITE, width=25)
    for y, w in ((228, 148), (284, 148), (340, 104)):
        line(d, [(162, y), (162 + w, y)], width=21)


def mark_display(d):
    rounded(d, (86, 116, 426, 356), 38, outline=WHITE, width=26)
    line(d, [(256, 356), (256, 414)], width=25)
    line(d, [(174, 416), (338, 416)], width=26)


def mark_cpu(d):
    rounded(d, (156, 156, 356, 356), 30, outline=WHITE, width=25)
    rounded(d, (208, 208, 304, 304), 14, outline=WHITE, width=21)
    for p in (204, 256, 308):
        line(d, [(p, 112), (p, 150)], width=21)
        line(d, [(p, 362), (p, 400)], width=21)
        line(d, [(112, p), (150, p)], width=21)
        line(d, [(362, p), (400, p)], width=21)


def mark_memory(d):
    rounded(d, (72, 164, 440, 350), 26, outline=WHITE, width=25)
    for x in (154, 230, 306):
        rounded(d, (x, 198, x + 50, 302), 9, outline=WHITE, width=19)
    for x in range(116, 420, 38):
        line(d, [(x, 350), (x, 396)], width=19)


def mark_network(d):
    for a, b in (((152, 160), (256, 344)), ((368, 160), (256, 344)), ((152, 160), (368, 160))):
        line(d, [a, b], width=22)
    for x, y in ((152, 160), (368, 160), (256, 344)):
        circ(d, x, y, 56, fill=INK, outline=WHITE, width=24)


def mark_wifi(d):
    circ(d, 256, 366, 25, fill=WHITE)
    for r in (86, 150, 214):
        arc(d, 256, 382, r, 228, 312, WHITE, 25)


def mark_settings(d):
    import math
    pts = []
    teeth = 8
    for i in range(teeth):
        a = 2 * math.pi * i / teeth
        for da, r in ((-0.23, 124), (-0.13, 164), (0.13, 164), (0.23, 124)):
            pts.append((256 + r * math.cos(a + da), 256 + r * math.sin(a + da)))
    poly(d, pts)
    circ(d, 256, 256, 54, fill=INK)
    circ(d, 256, 256, 21, fill=WHITE)


def mark_search(d):
    circ(d, 224, 218, 102, outline=WHITE, width=29)
    line(d, [(302, 296), (414, 408)], width=36)


def mark_sliders(d):
    for y, kx in ((154, 324), (256, 178), (358, 284)):
        line(d, [(112, y), (400, y)], width=22)
        circ(d, kx, y, 34, fill=INK, outline=WHITE, width=20)


def mark_database(d):
    box = tuple(v * SS for v in (144, 108, 368, 192))
    d.ellipse(box, outline=WHITE, width=int(24 * SS))
    line(d, [(144, 150), (144, 360)], width=24)
    line(d, [(368, 150), (368, 360)], width=24)
    arc(d, 256, 234, 112, 0, 180, WHITE, 23)
    arc(d, 256, 360, 112, 0, 180, WHITE, 24)


def mark_disc(d):
    circ(d, 256, 256, 148, outline=WHITE, width=27)
    circ(d, 256, 256, 44, outline=WHITE, width=23)
    arc(d, 256, 256, 98, 198, 258, MID, 18)


def mark_hex(d):
    import math
    for radius, width, fill in ((160, 28, None), (88, 0, WHITE)):
        pts = [(256 + radius * math.sin(i * math.pi / 3), 256 + radius * math.cos(i * math.pi / 3)) for i in range(6)]
        if fill:
            poly(d, pts, fill)
        else:
            line(d, pts + [pts[0]], width=width)


def mark_window(d):
    rounded(d, (88, 104, 424, 408), 36, outline=WHITE, width=25)
    line(d, [(94, 184), (418, 184)], width=23)
    for x in (142, 174, 206):
        circ(d, x, 146, 10, fill=WHITE)


def mark_store(d):
    pts = [(140, 190), (372, 190), (404, 420), (108, 420)]
    line(d, pts + [pts[0]], width=26)
    arc(d, 256, 190, 62, 180, 360, WHITE, 25)
    line(d, [(172, 190), (166, 230)], width=25)
    line(d, [(340, 190), (346, 230)], width=25)


def mark_battery(d):
    rounded(d, (94, 172, 392, 340), 34, outline=WHITE, width=26)
    rounded(d, (406, 222, 438, 290), 12, fill=WHITE)
    for x in (136, 194, 252):
        rounded(d, (x, 210, x + 40, 302), 7, fill=WHITE)


def mark_equalizer(d):
    for x, y in ((142, 214), (198, 304), (254, 170), (310, 280), (366, 228)):
        line(d, [(x, 112), (x, 400)], width=18)
        circ(d, x, y, 28, fill=INK, outline=WHITE, width=18)


def mark_printer(d):
    rounded(d, (176, 96, 336, 196), 14, outline=WHITE, width=22)
    rounded(d, (92, 184, 420, 352), 40, outline=WHITE, width=26)
    rounded(d, (162, 312, 350, 428), 16, fill=INK, outline=WHITE, width=23)
    circ(d, 362, 254, 11, fill=WHITE)


def mark_keyboard(d):
    rounded(d, (68, 154, 444, 378), 36, outline=WHITE, width=25)
    for row, y in enumerate((210, 268, 326)):
        xs = (124, 176, 228, 280, 332, 384) if row < 2 else (166, 232, 298, 364)
        for x in xs:
            rounded(d, (x - 15, y - 12, x + 15, y + 12), 8, fill=WHITE)


def mark_checklist(d):
    for y in (158, 256, 354):
        rounded(d, (96, y - 24, 144, y + 24), 12, outline=WHITE, width=20)
        line(d, [(178, y), (414, y)], width=24)
    line(d, [(102, 256), (118, 272), (150, 232)], width=20)


def mark_gauge(d):
    arc(d, 256, 294, 154, 180, 360, WHITE, 27)
    line(d, [(256, 294), (354, 186)], width=28)
    circ(d, 256, 294, 25, fill=WHITE)
    line(d, [(96, 424), (416, 424)], width=22)


def mark_power(d):
    arc(d, 256, 286, 132, -48, 228, WHITE, 32)
    line(d, [(256, 92), (256, 290)], width=36)


def mark_calendar(d):
    rounded(d, (106, 112, 406, 424), 38, outline=WHITE, width=25)
    line(d, [(112, 200), (400, 200)], width=24)
    for x in (186, 326):
        line(d, [(x, 84), (x, 142)], width=24)
    for y in (264, 336):
        for x in (172, 256, 340):
            rounded(d, (x - 20, y - 17, x + 20, y + 17), 8, fill=WHITE)


def mark_clock(d):
    circ(d, 256, 256, 150, outline=WHITE, width=27)
    line(d, [(256, 256), (256, 160)], width=28)
    line(d, [(256, 256), (338, 306)], width=28)
    circ(d, 256, 256, 17, fill=WHITE)


def mark_mail(d):
    rounded(d, (78, 142, 434, 376), 34, outline=WHITE, width=26)
    line(d, [(96, 174), (256, 286), (416, 174)], width=26)


def mark_trash(d):
    line(d, [(128, 154), (384, 154)], width=27)
    line(d, [(212, 154), (212, 108), (300, 108), (300, 154)], width=23)
    pts = [(166, 188), (346, 188), (324, 424), (188, 424)]
    line(d, pts + [pts[0]], width=26)
    line(d, [(224, 238), (232, 370)], width=19)
    line(d, [(288, 238), (280, 370)], width=19)


def mark_id(d):
    rounded(d, (68, 132, 444, 380), 36, outline=WHITE, width=25)
    circ(d, 176, 238, 40, fill=WHITE)
    line(d, [(124, 326), (152, 312), (200, 312), (228, 326)], width=20)
    for y, w in ((202, 150), (256, 150), (310, 104)):
        line(d, [(268, y), (268 + w, y)], width=21)


def mark_chart(d):
    line(d, [(88, 424), (424, 424)], width=22)
    for x, top in ((128, 300), (222, 224), (316, 152)):
        rounded(d, (x, top, x + 62, 418), 12, fill=WHITE)


MARKS = {
    "terminal": mark_terminal,
    "code": mark_code,
    "browser": mark_browser,
    "message": mark_message,
    "shield": lambda d: mark_shield(d, False),
    "shield-check": lambda d: mark_shield(d, True),
    "lock": mark_lock,
    "key": mark_key,
    "download": mark_download,
    "archive": mark_archive,
    "package": mark_package,
    "media": mark_media,
    "music": mark_music,
    "image": mark_image,
    "document": mark_document,
    "pdf": mark_pdf,
    "table": mark_table,
    "presentation": mark_presentation,
    "folder": mark_folder,
    "files": mark_files,
    "display": mark_display,
    "cpu": mark_cpu,
    "memory": mark_memory,
    "network": mark_network,
    "wifi": mark_wifi,
    "settings": mark_settings,
    "search": mark_search,
    "sliders": mark_sliders,
    "database": mark_database,
    "disc": mark_disc,
    "hex": mark_hex,
    "window": mark_window,
    "store": mark_store,
    "battery": mark_battery,
    "equalizer": mark_equalizer,
    "printer": mark_printer,
    "keyboard": mark_keyboard,
    "checklist": mark_checklist,
    "gauge": mark_gauge,
    "power": mark_power,
    "calendar": mark_calendar,
    "clock": mark_clock,
    "mail": mark_mail,
    "trash": mark_trash,
    "id": mark_id,
    "chart": mark_chart,
}

# File extension -> (pictogram, optional short label override)
FILE_GROUPS = {
    "lines": ("txt md log doc docx odt rtf", {
        "txt": pic_text, "md": pic_lines, "log": pic_lines, "doc": pic_lines,
        "docx": pic_lines, "odt": pic_lines, "rtf": pic_lines,
    }),
    "pdf": ("pdf", {"pdf": pic_bookmark}),
    "book": ("epub", {"epub": pic_book}),
    "table": ("csv xls xlsx ods", {e: pic_table for e in "csv xls xlsx ods".split()}),
    "slides": ("ppt pptx", {e: pic_slides for e in ("ppt", "pptx")}),
    "archive": ("zip rar 7z tar gz bz2 xz zst cab", {e: pic_archive for e in "zip rar 7z tar gz bz2 xz zst cab".split()}),
    "disc": ("iso", {"iso": pic_disc}),
    "image": ("png jpg jpeg gif bmp svg webp ico avif tiff raw psd", {e: pic_image for e in "png jpg jpeg gif bmp svg webp ico avif tiff raw psd".split()}),
    "audio": ("mp3 wav flac ogg aac m4a opus", {e: pic_audio for e in "mp3 wav flac ogg aac m4a opus".split()}),
    "video": ("mp4 mkv mov avi webm wmv", {e: pic_video for e in "mp4 mkv mov avi webm wmv".split()}),
    "code": ("py pyw rs go js ts tsx jsx css html xml c cpp h cs java kt lua", {e: pic_code for e in "py pyw rs go js ts tsx jsx css html xml c cpp h cs java kt lua".split()}),
    "term": ("bat cmd ps1 sh", {e: pic_terminal for e in "bat cmd ps1 sh".split()}),
    "sliders": ("json yaml yml toml ini cfg reg", {e: pic_sliders for e in "json yaml yml toml ini cfg reg".split()}),
    "database": ("sql db", {e: pic_database for e in "sql db".split()}),
    # exe and lnk are deliberately left out: rustyfiles prefers a theme icon for an extension over the program's or shortcut's own icon.
    "package": ("apk msi dll bak dat bin", {e: pic_package for e in "apk msi dll bak dat bin".split()}),
    "download": ("torrent", {"torrent": pic_download}),
}

LABEL_OVERRIDE = {"torrent": "TORR", "docx": "DOCX", "pptx": "PPTX", "xlsx": "XLSX"}


def make_file_icon(ext: str, pictogram, label: str):
    img = Image.new("RGBA", (DIM, DIM))
    d = ImageDraw.Draw(img)
    rounded(d, (72, 22, 440, 490), 38, fill=PAPER)
    # Folded corner: transparent cut, then a mid-grey fold.
    poly(d, [(304, 14), (452, 162), (452, 14)], (0, 0, 0, 0))
    poly(d, [(300, 32), (430, 162), (300, 162)], FOLD)
    rounded(d, (300, 24, 438, 162), 6, fill=None)
    pictogram(d)
    stencil_label(d, label)
    return finish(img, 256)


def make_app_icon(name: str, marker):
    img = Image.new("RGBA", (DIM, DIM))
    d = ImageDraw.Draw(img)
    rounded(d, (18, 18, 494, 494), 122, fill=INK, outline="#929292", width=10)
    marker(d)
    return finish(img, 512)


def contact_sheet(items, columns, thumb, gap, pad, bg, label_h=26):
    rows = (len(items) + columns - 1) // columns
    width = pad * 2 + columns * thumb + (columns - 1) * gap
    height = pad * 2 + rows * (thumb + label_h + gap) - gap
    sheet = Image.new("RGB", (width, height), bg)
    draw = ImageDraw.Draw(sheet)
    font = ImageFont.load_default(size=14)
    for i, (label, img) in enumerate(items):
        x = pad + (i % columns) * (thumb + gap)
        y = pad + (i // columns) * (thumb + label_h + gap)
        thumb_img = img.convert("RGBA").resize((thumb, thumb), Image.Resampling.LANCZOS)
        sheet.paste(thumb_img, (x, y), thumb_img)
        draw.text((x + thumb / 2, y + thumb + 12), label, fill="#B8B8B8", font=font, anchor="mt")
    return sheet


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    args = parser.parse_args()
    root = args.root
    if (root / "theme" / "Argus Mono").is_dir():
        theme_icons = root / "theme" / "Argus Mono" / "icons"
        app_icons = root / "icons" / "apps"
    else:
        theme_icons = root / "icons"
        app_icons = root / "app-icons"
    previews = root / "previews"
    for p in (theme_icons, app_icons, previews):
        p.mkdir(parents=True, exist_ok=True)

    # Theme icons: folder + every extension group.
    entries = [("folder", make_file_icon("folder", pic_lines, "DIR"))]
    folder_img = Image.new("RGBA", (DIM, DIM))
    fd = ImageDraw.Draw(folder_img)
    # Back plate with a tab, then the lighter front plate overlapping it.
    rounded(fd, (44, 70, 270, 224), 34, fill="#A2A2A2")
    rounded(fd, (44, 118, 468, 428), 42, fill="#A2A2A2")
    rounded(fd, (44, 154, 468, 444), 40, fill=PAPER)
    line(fd, [(360, 404), (418, 404)], FOLD, 14)
    folder_icon = finish(folder_img, 256)
    entries[0] = ("folder", folder_icon)

    for group, (exts, makers) in FILE_GROUPS.items():
        for ext in exts.split():
            label = LABEL_OVERRIDE.get(ext, ext.upper())
            icon = make_file_icon(ext, makers[ext], label)
            entries.append((ext, icon))

    # Unknown file: keep "file" as the fallback name.
    entries.append(("file", make_file_icon("file", pic_lines, "FILE")))
    # The folder icon is saved separately above; everything else here is a file.
    for name, icon in entries:
        target = theme_icons / ("folder.png" if name == "folder" else f"{name}.png")
        icon.save(target, optimize=True)

    contact_sheet(entries, 10, 92, 14, 26, "#0B0B0B").save(previews / "file-icons.png", optimize=True)

    app_entries = []
    for name, maker in MARKS.items():
        icon = make_app_icon(name, maker)
        target = app_icons / f"{name}.ico"
        icon.save(target, format="ICO", sizes=[(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (96, 96), (128, 128), (256, 256)])
        app_entries.append((name, icon))
    contact_sheet(app_entries, 8, 102, 14, 26, "#0B0B0B").save(previews / "app-icons.png", optimize=True)
    print(f"theme icons: {len(entries)}, app icons: {len(app_entries)}")


if __name__ == "__main__":
    main()
