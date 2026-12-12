#!/usr/bin/env python3
"""Generate Chroma's flat 2D SVG icon set (24x24, stroke=currentColor)
and the colored app logo + Windows .ico. Run from repo root."""
import os, struct, zlib

OUT = os.path.join(os.path.dirname(__file__), "..", "assets", "icons")
os.makedirs(OUT, exist_ok=True)

def svg(body: str, filled: bool = False) -> str:
    if filled:
        return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
                f'<g fill="currentColor">{body}</g></svg>\n')
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
            '<g fill="none" stroke="currentColor" stroke-width="2" '
            f'stroke-linecap="round" stroke-linejoin="round">{body}</g></svg>\n')

S = "<path d=\"{d}\"/>"
C = '<circle cx="{cx}" cy="{cy}" r="{r}"/>'
R = '<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}"/>'

ICONS = {
    "chev-left": S.format(d="M14.5 5 7.5 12l7 7"),
    "chev-right": S.format(d="M9.5 5l7 7-7 7"),
    "chev-down": S.format(d="M5 9.5l7 7 7-7"),
    "chev-up": S.format(d="M5 14.5l7-7 7 7"),
    "reload": S.format(d="M20 12a8 8 0 1 1-2.34-5.66M20 3v4.5h-4.5"),
    "stop": '<rect x="6" y="6" width="12" height="12" rx="1"/>',
    "home": S.format(d="M3.5 11 12 4l8.5 7M5.5 9.5V20h13V9.5M10 20v-5h4v5"),
    "plus": S.format(d="M12 5v14M5 12h14"),
    "minus": S.format(d="M5 12h14"),
    "close": S.format(d="M6 6l12 12M18 6 6 18"),
    "search": C.format(cx=11, cy=11, r=7) + S.format(d="M20.5 20.5 16.7 16.7"),
    "sliders": (S.format(d="M4 6h9M19 6h1M4 12h3M13 12h7M4 18h11M21 18h-1")
                + C.format(cx=16, cy=6, r=2) + C.format(cx=10, cy=12, r=2)
                + C.format(cx=18, cy=18, r=2)),
    "download": S.format(d="M12 3v11M6.5 10 12 15.5 17.5 10M4 20.5h16"),
    "star": S.format(d="M12 3l2.7 5.47 6.03.88-4.37 4.26 1.03 6.02L12 16.9l-5.39 2.73 1.03-6.02L3.27 9.35l6.03-.88z"),
    "lock": R.format(x=5, y=11, w=14, h=9, rx=2) + S.format(d="M8.5 11V7.5a3.5 3.5 0 0 1 7 0V11M12 15v2"),
    "shield": S.format(d="M12 3l7 2.6V11c0 4.9-3.4 8.4-7 10-3.6-1.6-7-5.1-7-10V5.6zM9 11.8l2.2 2.2L15.5 9.5"),
    "tabs": R.format(x=8, y=8, w=12, h=12, rx=2) + S.format(d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"),
    "menu": S.format(d="M4 7h16M4 12h16M4 17h16"),
    "trash": S.format(d="M4 7h16M9.5 7V4h5v3M6.5 7l1 13.5h9l1-13.5M10.2 11v5.5M13.8 11v5.5"),
    "edit": S.format(d="M17 3.5a2.1 2.1 0 0 1 3 3L8 18.5 3 20l1.5-5zM15 6l3 3"),
    "globe": C.format(cx=12, cy=12, r=9) + S.format(d="M3.2 9h17.6M3.2 15h17.6M12 3c2.4 2.6 3.7 5.7 3.7 9s-1.3 6.4-3.7 9c-2.4-2.6-3.7-5.7-3.7-9S9.6 5.6 12 3z"),
    "code": S.format(d="M8 6l-5.5 6L8 18M16 6l5.5 6L16 18M13.5 4.5l-3 15"),
    "activity": S.format(d="M3 12h4.5l2.5-6.5L13.5 18l2.5-6H21"),
    "filecode": S.format(d="M6 2.5h8L19 7.5V21a.5.5 0 0 1-.5.5h-12A.5.5 0 0 1 6 21zM14 2.5v5.5h5M9.8 13.2 7.6 15.4l2.2 2.2M14.2 13.2l2.2 2.2-2.2 2.2"),
    "clock": C.format(cx=12, cy=12, r=8.5) + S.format(d="M12 7.5V12l3 2"),
    "bookmark": S.format(d="M6.5 3.5h11V21L12 16.8 6.5 21z"),
    "eye": S.format(d="M2.5 12S6 5.8 12 5.8 21.5 12 21.5 12 18 18.2 12 18.2 2.5 12 2.5 12z") + C.format(cx=12, cy=12, r=3),
    "check": S.format(d="M4 12.8l4.8 4.8L20 6.8"),
    "alert": S.format(d="M12 3.5 2.5 20h19zM12 10v4.2") ,
    "copy": R.format(x=9, y=9, w=11, h=11, rx=2) + S.format(d="M5.5 15H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v.5"),
    "external": S.format(d="M14.5 4h5.5v5.5M19.5 4.5 11 13M19 14.5v4.7a1.8 1.8 0 0 1-1.8 1.8H6.2A1.8 1.8 0 0 1 4.4 19.2V8.2A1.8 1.8 0 0 1 6.2 6.4h4.3"),
    "resend": S.format(d="M21 12a9 9 0 1 1-2.64-6.36M21 3.5V9h-5.5"),
    "ban": C.format(cx=12, cy=12, r=8.5) + S.format(d="M6 6l12 12"),
    "save": S.format(d="M5 3.5h10.5L19 7v13a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V4.5A1 1 0 0 1 5 3.5zM8 3.5V8h7V3.5M8 21v-6.5h8V21"),
    "folder": S.format(d="M3 7.5A1.5 1.5 0 0 1 4.5 6h3.7l2 2.5h8.3a1.5 1.5 0 0 1 1.5 1.5v7.5a1.5 1.5 0 0 1-1.5 1.5h-14A1.5 1.5 0 0 1 3 17.5z"),
    "moon": S.format(d="M20.5 13.2A8.5 8.5 0 1 1 10.8 3.5a7 7 0 0 0 9.7 9.7z"),
    "sun": C.format(cx=12, cy=12, r=4) + S.format(d="M12 2.8v2.4M12 18.8v2.4M2.8 12h2.4M18.8 12h2.4M5 5l1.7 1.7M17.3 17.3 19 19M19 5l-1.7 1.7M6.7 17.3 5 19"),
    "book": S.format(d="M4 19.3A2.4 2.4 0 0 1 6.4 17H20V3.8H6.4A2.4 2.4 0 0 0 4 6.2zM4 19.3A2.4 2.4 0 0 0 6.4 21.7H20V17"),
    "pin": S.format(d="M9.5 4h5v5.2l2.8 3.8H6.7l2.8-3.8zM12 13v6.5M9 21.5h6"),
    "user": C.format(cx=12, cy=8, r=3.8) + S.format(d="M5 20.2c.8-3.4 3.6-5.2 7-5.2s6.2 1.8 7 5.2"),
    "user-off": C.format(cx=12, cy=8, r=3.8) + S.format(d="M5 20.2c.8-3.4 3.6-5.2 7-5.2s6.2 1.8 7 5.2M3.5 3.5l17 17"),
    "info": C.format(cx=12, cy=12, r=8.5) + S.format(d="M12 11v5.2"),
    "layout": R.format(x=3.5, y=4.5, w=17, h=15, rx=2) + S.format(d="M9.5 4.5v15"),
    "list": S.format(d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01"),
    "kebab": "",
    "pause-ring": C.format(cx=12, cy=12, r=8.5) + S.format(d="M10 9v6M14 9v6"),
    "play-ring": C.format(cx=12, cy=12, r=8.5) + S.format(d="M10 8.8v6.4L15.5 12z"),
    "half": "",  # placeholder removed below
}

FILLED = {
    "stop-fill": '<rect x="6.5" y="6.5" width="11" height="11" rx="1.5"/>',
    "play-fill": '<path d="M7.5 4.8v14.4a.8.8 0 0 0 1.2.68L20 12.68a.8.8 0 0 0 0-1.36L8.7 4.12a.8.8 0 0 0-1.2.68z" stroke="none"/>',
    "pause-fill": '<rect x="6.5" y="5" width="3.6" height="14" rx="1"/><rect x="13.9" y="5" width="3.6" height="14" rx="1"/>',
    "star-fill": '<path d="M12 3l2.7 5.47 6.03.88-4.37 4.26 1.03 6.02L12 16.9l-5.39 2.73 1.03-6.02L3.27 9.35l6.03-.88z" stroke="none"/>',
    "zap-fill": '<path d="M13 2.5 4.5 13.8h5.3L8.6 21.5l8.9-11.3h-5.3z" stroke="none"/>',
    "dot-fill": '<circle cx="12" cy="12" r="4.2" stroke="none"/>',
    "kebab-fill": '<circle cx="12" cy="5.2" r="1.7" stroke="none"/><circle cx="12" cy="12" r="1.7" stroke="none"/><circle cx="12" cy="18.8" r="1.7" stroke="none"/>',
    "alert-dot": '<circle cx="12" cy="16.9" r="1.4" stroke="none"/>',
}

for name, body in ICONS.items():
    if not body:
        continue
    with open(os.path.join(OUT, name + ".svg"), "w", encoding="utf-8") as f:
        f.write(svg(body))
with open(os.path.join(OUT, "alert.svg"), "w", encoding="utf-8") as f:
    f.write(svg(ICONS["alert"] + FILLED["alert-dot"]))
for name, body in FILLED.items():
    if name == "alert-dot":
        continue
    with open(os.path.join(OUT, name + ".svg"), "w", encoding="utf-8") as f:
        f.write(svg(body, filled=True))

# --- Chroma logo: flat three-sector disc (purple / blue / lavender),
# white ring, purple core. Geometry shared by the SVG and the PNG
# rasterizer below so .ico and SVG always match. ---
# Outer disc centre (128,128) r=116. Sector points on the disc:
#   A (33,62)   purple/blue split, upper left
#   B (232,77)  purple/lavender split, right (horizontal chord y=84)
#   E (114,243) blue/lavender split, bottom
#   D (94,129)  purple/blue split at the ring
#   F (161,164) blue/lavender split at the ring
COL_PURPLE = (0x7A, 0x4C, 0xFF)
COL_BLUE = (0x35, 0x68, 0xFF)
COL_LAVENDER = (0xE7, 0xE5, 0xFA)
COL_CORE = (0x5F, 0x33, 0xF5)
COL_RING = (255, 255, 255)

def _arc_pts(cx, cy, r, a0_deg, a1_deg, n=24):
    import math
    pts = []
    for i in range(n + 1):
        a = math.radians(a0_deg + (a1_deg - a0_deg) * i / n)
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts

# Angles (screen coords, y down) for A, B, E on r=116:
# A: atan2(-66,-95) ~ -145.2deg ; B: atan2(-51,104) ~ -26.1deg ;
# E: atan2(115,-14) ~ 96.9deg
PURPLE_POLY = _arc_pts(128, 128, 116, -145.2, -26.1) + [(140, 84), (94, 129)]
BLUE_POLY = _arc_pts(128, 128, 116, -145.2, -96.9) + [(114, 243), (161, 164), (94, 129)]

LOGO_COLOR = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">'
    '<circle cx="128" cy="128" r="116" fill="#e7e5fa"/>'
    '<path fill="#3568ff" d="M33 62 A116 116 0 0 0 114 243 L161 164 L94 129 Z"/>'
    '<path fill="#7a4cff" d="M33 62 A116 116 0 0 1 232 77 L140 84 L94 129 Z"/>'
    '<circle cx="128" cy="128" r="42" fill="none" stroke="#ffffff" stroke-width="11"/>'
    '<circle cx="128" cy="128" r="37" fill="#5f33f5"/></svg>\n'
)
with open(os.path.join(OUT, "logo-color.svg"), "w", encoding="utf-8") as f:
    f.write(LOGO_COLOR)

# --- Monochrome logo (currentColor): ring + core ---
LOGO_MONO = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
    '<circle cx="12" cy="12" r="8.6" fill="none" stroke="currentColor" stroke-width="2.4"/>'
    '<circle cx="12" cy="12" r="3.4" fill="currentColor"/></svg>\n'
)
with open(os.path.join(OUT, "logo.svg"), "w", encoding="utf-8") as f:
    f.write(LOGO_MONO)

# --- Minimal PNG rasterizer for the flat logo (no external deps) ---
def _in_poly(x, y, poly):
    inside = False
    n = len(poly)
    for i in range(n):
        x1, y1 = poly[i]
        x2, y2 = poly[(i + 1) % n]
        if (y1 > y) != (y2 > y) and x < (x2 - x1) * (y - y1) / (y2 - y1) + x1:
            inside = not inside
    return inside

def render_logo_png(size: int) -> bytes:
    S = size
    def px(x, y):
        sx = (x + 0.5) / S * 256.0
        sy = (y + 0.5) / S * 256.0
        d = ((sx - 128) ** 2 + (sy - 128) ** 2) ** 0.5
        if d > 116:
            return (0, 0, 0, 0)
        if d < 37:
            return COL_CORE + (255,)
        if 36.5 <= d <= 47.5:
            return COL_RING + (255,)
        if _in_poly(sx, sy, PURPLE_POLY):
            return COL_PURPLE + (255,)
        if _in_poly(sx, sy, BLUE_POLY):
            return COL_BLUE + (255,)
        return COL_LAVENDER + (255,)
    raw = bytearray()
    for y in range(S):
        raw.append(0)
        for x in range(S):
            raw.extend(px(x, y))
    def chunk(tag, data):
        c = tag + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", S, S, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")
    return png

def make_ico(path):
    sizes = [16, 24, 32, 48, 64, 128, 256]
    images = [render_logo_png(s) for s in sizes]
    out = struct.pack("<HHH", 0, 1, len(sizes))
    offset = 6 + 16 * len(sizes)
    entries = b""
    blobs = b""
    for s, img in zip(sizes, images):
        w = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(img), offset)
        blobs += img
        offset += len(img)
    with open(path, "wb") as f:
        f.write(out + entries + blobs)

make_ico(os.path.join(os.path.dirname(__file__), "..", "assets", "chroma.ico"))
print("icons written:", sorted(os.listdir(OUT)))
