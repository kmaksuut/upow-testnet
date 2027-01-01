#!/usr/bin/env python3
"""Generates deterministic dark-branded web icons, favicon, PWA manifest, and OpenGraph card."""

from __future__ import annotations

import json
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

OUT = Path(__file__).resolve().parent.parent / "apps" / "explorer" / "static"
OUT.mkdir(parents=True, exist_ok=True)

FAVICON_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <circle cx="128" cy="128" r="128" fill="#ffb38b"/>
  <path d="M78 76v55a50 50 0 0 0 100 0V76" stroke="#392018" stroke-width="25" stroke-linecap="round" fill="none"/>
  <path d="M128 88l15 15-15 15-15-15z" fill="#392018"/>
</svg>
"""


def draw_mark(size: int, bg_dark: bool = False) -> Image.Image:
    ss = max(size * 4, 512)
    img = Image.new("RGBA", (ss, ss), (14, 16, 19, 255) if bg_dark else (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = int(ss * 0.08) if bg_dark else 0
    d.ellipse([pad, pad, ss - pad, ss - pad], fill=(255, 179, 139, 255))

    def s(v: float) -> float:
        return pad + (v / 256.0) * (ss - 2 * pad)

    ink = (57, 32, 24, 255)
    sw = max(2, int((25.0 / 256.0) * (ss - 2 * pad)))
    # Vertical stems
    d.line([(s(78), s(76)), (s(78), s(131))], fill=ink, width=sw)
    d.line([(s(178), s(76)), (s(178), s(131))], fill=ink, width=sw)
    # Round top caps
    r = sw / 2
    for x in (78, 178):
        d.ellipse([s(x) - r, s(76) - r, s(x) + r, s(76) + r], fill=ink)
    # Bottom arc (approximation with smooth thick arc)
    d.arc(
        [s(78) - r, s(81) - r, s(178) + r, s(181) + r],
        start=0,
        end=180,
        fill=ink,
        width=sw,
    )
    # Diamond center
    d.polygon(
        [(s(128), s(88)), (s(143), s(103)), (s(128), s(118)), (s(113), s(103))],
        fill=ink,
    )
    return img.resize((size, size), Image.Resampling.LANCZOS)


def load_font(size: int, bold: bool = False):
    candidates = [
        r"C:\Windows\Fonts\segoeuib.ttf" if bold else r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arialbd.ttf" if bold else r"C:\Windows\Fonts\arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf" if bold else "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]
    for path in candidates:
        p = Path(path)
        if p.is_file():
            return ImageFont.truetype(str(p), size)
    return ImageFont.load_default()


def build_og_image() -> Image.Image:
    W, H = 1200, 630
    img = Image.new("RGB", (W, H), (14, 16, 19))
    d = ImageDraw.Draw(img)

    # Subtle architectural card border and grid accent
    d.rounded_rectangle([40, 40, W - 40, H - 40], radius=24, fill=(20, 23, 28), outline=(38, 43, 52), width=2)
    # Top accent bar
    d.rectangle([40, 40, W - 40, 48], fill=(255, 179, 139))

    # Emblem
    mark = draw_mark(164, bg_dark=False)
    img.paste(mark, (96, 150), mark)

    f_eyebrow = load_font(22, bold=True)
    f_title = load_font(68, bold=True)
    f_sub = load_font(32, bold=False)
    f_meta = load_font(22, bold=False)

    version_str = "1.0.8"
    cargo_toml = Path(__file__).resolve().parent.parent / "Cargo.toml"
    if cargo_toml.is_file():
        import re as _re
        m = _re.search(r'\[workspace\.package\][^\[]*?version\s*=\s*"([^"]+)"', cargo_toml.read_text(encoding="utf-8"))
        if m:
            version_str = m.group(1)
    d.text((304, 148), f"PUBLIC TESTNET · UPOW-TESTNET-2 · V{version_str}", font=f_eyebrow, fill=(255, 179, 139))
    d.text((304, 190), "U-PoW", font=f_title, fill=(242, 241, 237))
    d.text((304, 272), "Universal Proof of Work", font=f_sub, fill=(224, 222, 216))

    # Feature pills
    pills = ["Argon2d CPU PoW", "ML-DSA-44 Post-Quantum", "Zero Premine", "120s Target"]
    px = 96
    py = 408
    f_pill = load_font(20, bold=True)
    for text in pills:
        bbox = d.textbbox((0, 0), text, font=f_pill)
        tw = bbox[2] - bbox[0]
        pw = tw + 38
        d.rounded_rectangle([px, py, px + pw, py + 48], radius=24, fill=(27, 31, 38), outline=(53, 60, 73), width=2)
        d.text((px + 19, py + 11), text, font=f_pill, fill=(242, 241, 237))
        px += pw + 16

    d.line([(96, 502), (W - 96, 502)], fill=(38, 43, 52), width=2)
    d.text((96, 526), "Open-source Layer-1 ledger · Explorer, Web Miner, Desktop & Android · github.com/kmaksuut/upow-testnet", font=f_meta, fill=(168, 175, 186))
    return img


def main() -> None:
    (OUT / "favicon.svg").write_text(FAVICON_SVG, encoding="utf-8")

    ico_16 = draw_mark(16, bg_dark=False)
    ico_32 = draw_mark(32, bg_dark=False)
    ico_48 = draw_mark(48, bg_dark=False)
    ico_48.save(OUT / "favicon.ico", format="ICO", sizes=[(16, 16), (32, 32), (48, 48)])

    draw_mark(180, bg_dark=True).save(OUT / "apple-touch-icon.png", format="PNG", optimize=True)
    draw_mark(192, bg_dark=True).save(OUT / "icon-192.png", format="PNG", optimize=True)
    draw_mark(512, bg_dark=True).save(OUT / "icon-512.png", format="PNG", optimize=True)

    og = build_og_image()
    og.save(OUT / "og-image.png", format="PNG", optimize=True)

    manifest = {
        "name": "U-PoW — Universal Proof of Work",
        "short_name": "U-PoW",
        "description": "CPU-oriented Argon2d proof-of-work Layer-1 ledger with post-quantum ML-DSA-44 signatures, live explorer, and browser solo miner.",
        "start_url": "/",
        "display": "standalone",
        "background_color": "#0e1013",
        "theme_color": "#0e1013",
        "lang": "en",
        "icons": [
            {"src": "/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any maskable"},
            {"src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable"},
            {"src": "/favicon.svg", "sizes": "any", "type": "image/svg+xml"},
        ],
    }
    (OUT / "manifest.webmanifest").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    for f in sorted(OUT.iterdir()):
        print(f"{f.name}: {f.stat().st_size} bytes")


if __name__ == "__main__":
    main()
