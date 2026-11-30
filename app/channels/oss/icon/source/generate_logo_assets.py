"""Generates Ferry's logo assets (app icon, monochrome mark, wordmark lockups).

Usage: python3 generate_logo_assets.py OUT_DIR   (needs fontTools and the Inter font)

Writes ferry-icon.svg (the app icon, kept next to this script) and the SVGs that
replace Warp's logos under app/assets/bundled/svg/ (same file names, so the code
that loads them is unchanged). The PNG/ICO icons in ../no-padding/ are renders of
ferry-icon.svg (e.g. headless Chrome at 1024px, then downscaled with Lanczos).
"""
import sys, os
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)

# Artwork on a 1024 canvas. The tile is 64..960; content is vertically centred.
DY = -36
CHEVRON = f"M300 {300+DY} L520 {460+DY} L300 {620+DY}"
CURSOR = (580, 560 + DY, 160, 64)
WAVE1 = f"M230 {730+DY} q70 -46 140 0 t140 0 t140 0 t140 0"
WAVE2 = f"M300 {822+DY} q70 -40 140 0 t140 0 t140 0"

DEFS = '''<defs>
<linearGradient id="fbg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#1B3A5C"/><stop offset="1" stop-color="#0B1724"/></linearGradient>
<linearGradient id="fsea" x1="230" y1="0" x2="790" y2="0" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#3FD1C7"/><stop offset="1" stop-color="#4AA3F0"/></linearGradient>
</defs>'''

def icon_body():
    x, y, w, h = CURSOR
    return f'''<rect x="64" y="64" width="896" height="896" rx="200" fill="url(#fbg)"/>
<path d="{CHEVRON}" fill="none" stroke="#F4F7FA" stroke-width="84" stroke-linecap="round" stroke-linejoin="round"/>
<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="32" fill="#F4F7FA"/>
<path d="{WAVE1}" fill="none" stroke="url(#fsea)" stroke-width="44" stroke-linecap="round"/>
<path d="{WAVE2}" fill="none" stroke="url(#fsea)" stroke-width="34" stroke-linecap="round" stroke-opacity="0.55"/>'''

def write(name, s):
    with open(os.path.join(OUT, name), "w") as f:
        f.write(s)

# 1. Full-colour app icon.
write("ferry-icon.svg", f'<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">\n{DEFS}\n{icon_body()}\n</svg>\n')

# 2. Monochrome mark (no tile, one wave), tinted by the UI. Bounding box of the
# strokes on the 1024 canvas.
def mono(color, w, h, pad=0.0):
    bx0, by0, bx1, by1 = 186, 200, 834, 744
    bw, bh = bx1 - bx0, by1 - by0
    scale = min(w * (1 - pad) / bw, h * (1 - pad) / bh)
    tx = (w - bw * scale) / 2 - bx0 * scale
    ty = (h - bh * scale) / 2 - by0 * scale
    x, y, cw, ch = CURSOR
    return f'''<svg width="{w}" height="{h}" viewBox="0 0 {w} {h}" fill="none" xmlns="http://www.w3.org/2000/svg">
<g transform="translate({tx:.3f} {ty:.3f}) scale({scale:.5f})">
<path d="{CHEVRON}" stroke="{color}" stroke-width="96" stroke-linecap="round" stroke-linejoin="round"/>
<rect x="{x}" y="{y}" width="{cw}" height="{ch+8}" rx="36" fill="{color}"/>
<path d="{WAVE1}" stroke="{color}" stroke-width="56" stroke-linecap="round"/>
</g>
</svg>
'''
write("warp-drive.svg", mono("#FAF9F6", 24, 24, 0.12))
write("warp-logo-neutral.svg", mono("#FAF9F6", 38, 30, 0.04))

# 3. Square logo used on the sign-in dialog (253x200 canvas).
def placed_icon(size, x, y):
    s = size / 1024
    return f'<g transform="translate({x} {y}) scale({s:.5f})">{icon_body()}</g>'
sq = f'<svg width="253" height="200" viewBox="0 0 253 200" fill="none" xmlns="http://www.w3.org/2000/svg">\n{DEFS}\n{placed_icon(200, (253-200)/2, 0)}\n</svg>\n'
write("warp-logo-light.svg", sq)
write("warp-logo-dark.svg", sq)

# 4. Icon + "Ferry" wordmark (764x179), text converted to outlines (Inter, OFL).
font = TTFont("/usr/share/fonts/opentype/inter/Inter-SemiBold.otf")
gs = font.getGlyphSet()
cmap = font.getBestCmap()
upm = font["head"].unitsPerEm
def text_path(text, size, x, baseline):
    pen = SVGPathPen(gs)
    s = size / upm
    cx = 0
    hmtx = font["hmtx"]
    for ch in text:
        g = cmap[ord(ch)]
        tp = TransformPen(pen, (s, 0, 0, -s, x + cx * s, baseline))
        gs[g].draw(tp)
        cx += hmtx[g][0]
    return pen.getCommands(), cx * s
for name, color in (("warp-logo-with-light-title.svg", "#FAF9F6"), ("warp-logo-with-dark-title.svg", "#121212")):
    d, width = text_path("Ferry", 112, 0, 0)
    icon = 160
    gap = 36
    total = icon + gap + width
    x0 = (764 - total) / 2
    d, _ = text_path("Ferry", 112, x0 + icon + gap, 89.5 + 112 * 0.36)
    write(name, f'<svg width="764" height="179" viewBox="0 0 764 179" fill="none" xmlns="http://www.w3.org/2000/svg">\n{DEFS}\n{placed_icon(icon, x0, 9.5)}\n<path d="{d}" fill="{color}"/>\n</svg>\n')
print("ok")
