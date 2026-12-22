#!/usr/bin/env python3
"""Generate Warko's artistic brand icons, macOS Icon Composer .icon bundles, and in-app SVGs.

Shares the warm obsidian + sunlit amber-terracotta + celadon-jade + fjord-petrol visual
language with sibling project Arko, compiled through Apple's `actool` + `ictool` + AppKit
pipeline for authentic macOS glass rim lighting and layer shadows.
"""

from __future__ import annotations

import atexit
import json
import plistlib
import shutil
import subprocess
import tempfile
import uuid
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[3]
BRAND_DIR = Path(__file__).resolve().parent
ICTOOL = Path(
    "/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool"
)
LZ = Image.Resampling.LANCZOS

# Three sculptural layers on a 1024x1024 canvas (inset ~148..876):
# - `back`: Left celadon-jade wing & first valley of the sculptural `W`
# - `front`: Interlocking right fjord-petrol wave-keel & second valley / cursor base of `W`
# - `sun`: Twin asymmetric sunlit cream-amber-terracotta flame/sail facets rising from the two `W` valleys
MARK_PATHS = {
    "sun": (
        # Main soaring sunlit sail rising cleanly above the right valley of the W
        "M496 144"
        "C636 212 722 326 732 460"
        "C678 440 622 442 572 462"
        "C548 356 522 250 496 144Z"
        # Left companion sunlit sail separated by a clean calligraphic mast channel
        "M444 236"
        "C352 296 304 380 308 468"
        "C352 450 396 448 438 462"
        "C448 388 450 312 444 236Z"
    ),
    "back": (
        # Left sweeping celadon-jade wing curving into the first valley and up to the central apex
        "M148 284"
        "C236 372 292 504 344 652"
        "C400 596 456 536 516 492"
        "L548 620"
        "L380 804"
        "L316 804"
        "C272 804 236 776 212 716"
        "C168 604 150 444 148 284Z"
    ),
    "front": (
        # Interlocking deep fjord-petrol wave sweeping from the left keel up to the shared central
        # apex, dipping into the right valley, and soaring up the right wing to the horizon base
        "M300 804"
        "C392 716 456 608 516 492"
        "C576 544 632 600 684 652"
        "C740 508 792 376 876 284"
        "C874 448 854 608 812 716"
        "C788 776 752 804 708 804"
        "L300 804Z"
    ),
}

LAYER_GRADIENTS = {
    "light": {
        "sun": ("x1='48%' y1='14%' x2='36%' y2='58%'", [
            ("0%", "#FFF6E3"),
            ("38%", "#F0BE8A"),
            ("78%", "#CC7B59"),
            ("100%", "#924A42"),
        ]),
        "back": ("x1='16%' y1='26%' x2='56%' y2='80%'", [
            ("0%", "#A8D2C6"),
            ("52%", "#568287"),
            ("100%", "#253C49"),
        ]),
        "front": ("x1='86%' y1='28%' x2='32%' y2='82%'", [
            ("0%", "#76A3A6"),
            ("48%", "#365668"),
            ("100%", "#1B2936"),
        ]),
    },
    "dark": {
        "sun": ("x1='48%' y1='14%' x2='36%' y2='58%'", [
            ("0%", "#FFF4DD"),
            ("40%", "#EBB680"),
            ("80%", "#C47252"),
            ("100%", "#87423B"),
        ]),
        "back": ("x1='16%' y1='26%' x2='56%' y2='80%'", [
            ("0%", "#9CC7BB"),
            ("54%", "#4E797E"),
            ("100%", "#203541"),
        ]),
        "front": ("x1='86%' y1='28%' x2='32%' y2='82%'", [
            ("0%", "#6D999C"),
            ("50%", "#314E5F"),
            ("100%", "#16232E"),
        ]),
    },
    "tinted": {
        "sun": ("x1='50%' y1='15%' x2='50%' y2='60%'", [
            ("0%", "#FFFFFF"),
            ("100%", "#D8DCE2"),
        ]),
        "back": ("x1='20%' y1='26%' x2='56%' y2='80%'", [
            ("0%", "#E4E8EE"),
            ("100%", "#98A1AC"),
        ]),
        "front": ("x1='84%' y1='28%' x2='32%' y2='82%'", [
            ("0%", "#C5CCD5"),
            ("100%", "#5D6672"),
        ]),
    },
}


def layer_svg(part: str, appearance: str) -> str:
    coords, stops = LAYER_GRADIENTS[appearance][part]
    stops_xml = "".join(
        f'<stop offset="{offset}" stop-color="{color}"/>' for offset, color in stops
    )
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024" fill="none">'
        f'<defs><linearGradient id="g" {coords}>{stops_xml}</linearGradient></defs>'
        f'<path d="{MARK_PATHS[part]}" fill="url(#g)"/>'
        "</svg>\n"
    )


def icon_composer_json() -> dict:
    return {
        "groups": [
            {
                "name": "sun",
                "lighting": "individual",
                "blur-material": 0.18,
                "layers": [
                    {
                        "name": "sun",
                        "glass": False,
                        "image-name-specializations": [
                            {"value": "sun-light.svg"},
                            {"appearance": "dark", "value": "sun-dark.svg"},
                            {"appearance": "tinted", "value": "sun-tinted.svg"},
                        ],
                    }
                ],
                "shadow": {"kind": "layer-color", "opacity": 0.30},
                "specular": False,
                "translucency": {"enabled": False, "value": 0.2},
            },
            {
                "name": "front",
                "lighting": "individual",
                "blur-material": 0.18,
                "layers": [
                    {
                        "name": "front",
                        "glass": False,
                        "image-name-specializations": [
                            {"value": "front-light.svg"},
                            {"appearance": "dark", "value": "front-dark.svg"},
                            {"appearance": "tinted", "value": "front-tinted.svg"},
                        ],
                    }
                ],
                "shadow": {"kind": "layer-color", "opacity": 0.36},
                "specular": False,
                "translucency": {"enabled": False, "value": 0.2},
            },
            {
                "name": "back",
                "lighting": "individual",
                "blur-material": 0.18,
                "layers": [
                    {
                        "name": "back",
                        "glass": False,
                        "image-name-specializations": [
                            {"value": "back-light.svg"},
                            {"appearance": "dark", "value": "back-dark.svg"},
                            {"appearance": "tinted", "value": "back-tinted.svg"},
                        ],
                    }
                ],
                "shadow": {"kind": "neutral", "opacity": 0.24},
                "specular": False,
                "translucency": {"enabled": False, "value": 0.2},
            },
        ],
        "supported-platforms": {"squares": ["macOS"]},
        "fill-specializations": [
            {
                "value": {
                    "linear-gradient": [
                        "srgb:0.14118,0.11373,0.12941,1.00000",
                        "srgb:0.08235,0.06667,0.08235,1.00000",
                    ],
                    "orientation": {
                        "start": {"x": 0.5, "y": 0},
                        "stop": {"x": 0.5, "y": 1},
                    },
                }
            },
            {
                "appearance": "dark",
                "value": {
                    "linear-gradient": [
                        "srgb:0.12157,0.09804,0.11373,1.00000",
                        "srgb:0.06275,0.05098,0.06667,1.00000",
                    ],
                    "orientation": {
                        "start": {"x": 0.5, "y": 0},
                        "stop": {"x": 0.5, "y": 1},
                    },
                }
            },
            {
                "appearance": "tinted",
                "value": {
                    "linear-gradient": [
                        "srgb:0.55686,0.58824,0.62745,1.00000",
                        "srgb:0.40784,0.44314,0.48627,1.00000",
                    ],
                    "orientation": {
                        "start": {"x": 0.5, "y": 0},
                        "stop": {"x": 0.5, "y": 1},
                    },
                }
            },
        ],
    }


def write_icon_bundle(icon_dir: Path) -> None:
    if icon_dir.exists():
        shutil.rmtree(icon_dir)
    assets_dir = icon_dir / "Assets"
    assets_dir.mkdir(parents=True, exist_ok=True)
    (icon_dir / "icon.json").write_text(
        json.dumps(icon_composer_json(), indent=2) + "\n", encoding="utf-8"
    )
    for part in ("sun", "front", "back"):
        for appearance in ("light", "dark", "tinted"):
            (assets_dir / f"{part}-{appearance}.svg").write_text(
                layer_svg(part, appearance), encoding="utf-8"
            )


def build_swift_tools() -> tuple[Path, Path, Path]:
    work = Path(tempfile.mkdtemp(prefix="warko-icon-tools-"))
    atexit.register(shutil.rmtree, work, True)

    stub_src = work / "stub.c"
    stub_src.write_text("int main(void){return 0;}\n", encoding="utf-8")
    stub_bin = work / "Stub"
    subprocess.run(["clang", "-O0", "-o", str(stub_bin), str(stub_src)], check=True)

    capture_src = work / "capture.swift"
    capture_src.write_text(
        """import AppKit
let appPath = CommandLine.arguments[1]
let outPath = CommandLine.arguments[2]
let icon = NSWorkspace.shared.icon(forFile: appPath)
icon.size = NSSize(width: 1024, height: 1024)
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: 2048, pixelsHigh: 2048,
    bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false,
    colorSpaceName: .calibratedRGB,
    bytesPerRow: 0, bitsPerPixel: 0
)!
rep.size = NSSize(width: 1024, height: 1024)
NSGraphicsContext.saveGraphicsState()
let ctx = NSGraphicsContext(bitmapImageRep: rep)!
NSGraphicsContext.current = ctx
ctx.imageInterpolation = .high
NSAppearance(named: .aqua)!.performAsCurrentDrawingAppearance {
    icon.draw(in: NSRect(x: 0, y: 0, width: 1024, height: 1024), from: .zero, operation: .sourceOver, fraction: 1.0)
}
NSGraphicsContext.restoreGraphicsState()
let png = rep.representation(using: .png, properties: [:])!
try png.write(to: URL(fileURLWithPath: outPath))
""",
        encoding="utf-8",
    )
    capture_bin = work / "capture"
    subprocess.run(["swiftc", "-O", "-o", str(capture_bin), str(capture_src)], check=True)

    wordmark_src = work / "wordmark.swift"
    wordmark_src.write_text(
        """import AppKit
import CoreText

let text = CommandLine.arguments[1]
let fontSize = CGFloat(Double(CommandLine.arguments[2])!)
let originX = CGFloat(Double(CommandLine.arguments[3])!)
let baselineY = CGFloat(Double(CommandLine.arguments[4])!)

let sysFont = NSFont.systemFont(ofSize: fontSize, weight: .semibold)
let descriptor = sysFont.fontDescriptor.withDesign(.rounded) ?? sysFont.fontDescriptor
let font = NSFont(descriptor: descriptor, size: fontSize) ?? sysFont
let ctFont = font as CTFont

let attrString = NSAttributedString(
    string: text,
    attributes: [
        .font: font,
        .kern: -fontSize * 0.025
    ]
)
let line = CTLineCreateWithAttributedString(attrString)
let runs = CTLineGetGlyphRuns(line) as! [CTRun]

let combined = CGMutablePath()
for run in runs {
    let count = CTRunGetGlyphCount(run)
    var glyphs = [CGGlyph](repeating: 0, count: count)
    var positions = [CGPoint](repeating: .zero, count: count)
    CTRunGetGlyphs(run, CFRangeMake(0, count), &glyphs)
    CTRunGetPositions(run, CFRangeMake(0, count), &positions)
    for i in 0..<count {
        if let path = CTFontCreatePathForGlyph(ctFont, glyphs[i], nil) {
            // CoreText uses y-up; flip vertically onto SVG y-down baseline.
            let transform = CGAffineTransform(translationX: originX + positions[i].x, y: baselineY - positions[i].y)
                .scaledBy(x: 1.0, y: -1.0)
            combined.addPath(path, transform: transform)
        }
    }
}

var d = ""
combined.applyWithBlock { elemPtr in
    let elem = elemPtr.pointee
    let pts = elem.points
    func fmt(_ v: CGFloat) -> String { String(format: "%.2f", v) }
    switch elem.type {
    case .moveToPoint:
        d += "M\\(fmt(pts[0].x)) \\(fmt(pts[0].y))"
    case .addLineToPoint:
        d += "L\\(fmt(pts[0].x)) \\(fmt(pts[0].y))"
    case .addQuadCurveToPoint:
        d += "Q\\(fmt(pts[0].x)) \\(fmt(pts[0].y)) \\(fmt(pts[1].x)) \\(fmt(pts[1].y))"
    case .addCurveToPoint:
        d += "C\\(fmt(pts[0].x)) \\(fmt(pts[0].y)) \\(fmt(pts[1].x)) \\(fmt(pts[1].y)) \\(fmt(pts[2].x)) \\(fmt(pts[2].y))"
    case .closeSubpath:
        d += "Z"
    @unknown default:
        break
    }
}
print(d)
""",
        encoding="utf-8",
    )
    wordmark_bin = work / "wordmark"
    subprocess.run(["swiftc", "-O", "-o", str(wordmark_bin), str(wordmark_src)], check=True)

    return stub_bin, capture_bin, wordmark_bin


def capture_mac_glass_icon(icon_dir: Path, stub_bin: Path, capture_bin: Path) -> Image.Image:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        tag = uuid.uuid4().hex[:10]
        app = root / f"WarkoCap-{tag}.app"
        macos = app / "Contents/MacOS"
        res = app / "Contents/Resources"
        macos.mkdir(parents=True)
        res.mkdir(parents=True)
        shutil.copy2(stub_bin, macos / "Stub")
        subprocess.run(
            [
                "xcrun",
                "actool",
                "--compile",
                str(res),
                "--app-icon",
                icon_dir.stem,
                "--platform",
                "macosx",
                "--minimum-deployment-target",
                "26.0",
                "--output-partial-info-plist",
                str(root / "partial.plist"),
                str(icon_dir),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        plist = {
            "CFBundleExecutable": "Stub",
            "CFBundleIdentifier": f"dev.warko.iconcap.{tag}",
            "CFBundleIconName": icon_dir.stem,
            "CFBundleIconFile": icon_dir.stem,
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": "1.0",
            "CFBundleVersion": "1",
        }
        (app / "Contents/Info.plist").write_bytes(plistlib.dumps(plist))
        subprocess.run(
            ["codesign", "--force", "--sign", "-", str(app)],
            check=True,
            stderr=subprocess.DEVNULL,
        )
        ns_path = root / "mac-2048.png"
        subprocess.run([str(capture_bin), str(app), str(ns_path)], check=True)
        ic_mask_path = root / "ic-mac.png"
        subprocess.run(
            [
                str(ICTOOL),
                str(icon_dir),
                "--export-image",
                "--output-file",
                str(ic_mask_path),
                "--platform",
                "macOS",
                "--rendition",
                "Default",
                "--width",
                "1024",
                "--height",
                "1024",
                "--scale",
                "1",
                "--design-generation",
                "27",
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        raw = Image.open(ns_path).convert("RGBA")
        solid_box = raw.getchannel("A").point(lambda v: 255 if v >= 240 else 0).getbbox()
        tile = raw.crop(solid_box).resize((1024, 1024), LZ)
        tile.putalpha(Image.open(ic_mask_path).convert("RGBA").getchannel("A"))
        return tile.copy()


def write_svg_brand_suite(wordmark_bin: Path) -> None:
    # 1. Pure standalone brand mark SVG (`assets/brand/warko/warko-mark.svg`)
    mark_svg = (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="112 112 800 800" width="800" height="800" fill="none">\n'
        "  <defs>\n"
        '    <linearGradient id="wsun" x1="48%" y1="14%" x2="36%" y2="58%">'
        '<stop offset="0%" stop-color="#FFF5E0"/><stop offset="42%" stop-color="#ECBA85"/>'
        '<stop offset="100%" stop-color="#C47152"/></linearGradient>\n'
        '    <linearGradient id="wback" x1="16%" y1="26%" x2="56%" y2="80%">'
        '<stop offset="0%" stop-color="#A6D0C4"/><stop offset="55%" stop-color="#558085"/>'
        '<stop offset="100%" stop-color="#253C49"/></linearGradient>\n'
        '    <linearGradient id="wfront" x1="86%" y1="28%" x2="32%" y2="82%">'
        '<stop offset="0%" stop-color="#74A0A3"/><stop offset="50%" stop-color="#355466"/>'
        '<stop offset="100%" stop-color="#1B2936"/></linearGradient>\n'
        "  </defs>\n"
        f'  <path id="sun" d="{MARK_PATHS["sun"]}" fill="url(#wsun)"/>\n'
        f'  <path id="back" d="{MARK_PATHS["back"]}" fill="url(#wback)"/>\n'
        f'  <path id="front" d="{MARK_PATHS["front"]}" fill="url(#wfront)"/>\n'
        "</svg>\n"
    )
    (BRAND_DIR / "warko-mark.svg").write_text(mark_svg, encoding="utf-8")

    svg_dir = ROOT / "app/assets/bundled/svg"

    # 2. Full-color artistic logo mark for Auth / Header (`warp-logo-light.svg` & `warp-logo-dark.svg`)
    for filename in ("warp-logo-light.svg", "warp-logo-dark.svg"):
        logo_svg = (
            '<svg width="240" height="200" viewBox="100 112 824 760" fill="none" xmlns="http://www.w3.org/2000/svg">\n'
            "  <defs>\n"
            '    <linearGradient id="wsun" x1="48%" y1="14%" x2="36%" y2="58%">'
            '<stop offset="0%" stop-color="#FFF5E0"/><stop offset="42%" stop-color="#ECBA85"/>'
            '<stop offset="100%" stop-color="#C47152"/></linearGradient>\n'
            '    <linearGradient id="wback" x1="16%" y1="26%" x2="56%" y2="80%">'
            '<stop offset="0%" stop-color="#A6D0C4"/><stop offset="55%" stop-color="#558085"/>'
            '<stop offset="100%" stop-color="#253C49"/></linearGradient>\n'
            '    <linearGradient id="wfront" x1="86%" y1="28%" x2="32%" y2="82%">'
            '<stop offset="0%" stop-color="#74A0A3"/><stop offset="50%" stop-color="#355466"/>'
            '<stop offset="100%" stop-color="#1B2936"/></linearGradient>\n'
            "  </defs>\n"
            f'  <path d="{MARK_PATHS["sun"]}" fill="url(#wsun)"/>\n'
            f'  <path d="{MARK_PATHS["back"]}" fill="url(#wback)"/>\n'
            f'  <path d="{MARK_PATHS["front"]}" fill="url(#wfront)"/>\n'
            "</svg>\n"
        )
        (svg_dir / filename).write_text(logo_svg, encoding="utf-8")

    # 3. Subtle translucent neutral watermark for empty pane Get Started view (`warp-logo-neutral.svg`)
    neutral_svg = (
        '<svg width="38" height="32" viewBox="112 128 800 720" fill="none" xmlns="http://www.w3.org/2000/svg">\n'
        f'  <path d="{MARK_PATHS["sun"]}" fill="#FAF9F6" fill-opacity="0.22"/>\n'
        f'  <path d="{MARK_PATHS["back"]}" fill="#FAF9F6" fill-opacity="0.14"/>\n'
        f'  <path d="{MARK_PATHS["front"]}" fill="#FAF9F6" fill-opacity="0.19"/>\n'
        "</svg>\n"
    )
    (svg_dir / "warp-logo-neutral.svg").write_text(neutral_svg, encoding="utf-8")

    # 4. Crisp 24x24 UI glyph icons (`warp.svg`, `warp-2.svg`, `warp-3.svg`)
    # Note: WarpUI tints single-color SVGs using fill alpha, so layered opacities preserve sculptural depth!
    for filename, base_fill in (
        ("warp.svg", "#FAF9F6"),
        ("warp-2.svg", "white"),
        ("warp-3.svg", "white"),
    ):
        glyph_svg = (
            '<svg width="24" height="24" viewBox="112 120 800 740" fill="none" xmlns="http://www.w3.org/2000/svg">\n'
            f'  <path d="{MARK_PATHS["sun"]}" fill="{base_fill}"/>\n'
            f'  <path d="{MARK_PATHS["back"]}" fill="{base_fill}" fill-opacity="0.72"/>\n'
            f'  <path d="{MARK_PATHS["front"]}" fill="{base_fill}" fill-opacity="0.92"/>\n'
            "</svg>\n"
        )
        (svg_dir / filename).write_text(glyph_svg, encoding="utf-8")

    # 5. About-page lockup with color sculptural mark + outlined CoreText "Warko" wordmark
    wordmark_path = (
        subprocess.check_output([str(wordmark_bin), "Warko", "116", "248", "130"])
        .decode("utf-8")
        .strip()
    )
    for filename, text_fill in (
        ("warp-logo-with-light-title.svg", "#FAF7F2"),
        ("warp-logo-with-dark-title.svg", "#171316"),
    ):
        lockup_svg = (
            '<svg width="640" height="180" viewBox="0 0 640 180" fill="none" xmlns="http://www.w3.org/2000/svg">\n'
            "  <defs>\n"
            '    <linearGradient id="wsun" x1="48%" y1="14%" x2="36%" y2="58%">'
            '<stop offset="0%" stop-color="#FFF5E0"/><stop offset="42%" stop-color="#ECBA85"/>'
            '<stop offset="100%" stop-color="#C47152"/></linearGradient>\n'
            '    <linearGradient id="wback" x1="16%" y1="26%" x2="56%" y2="80%">'
            '<stop offset="0%" stop-color="#A6D0C4"/><stop offset="55%" stop-color="#558085"/>'
            '<stop offset="100%" stop-color="#253C49"/></linearGradient>\n'
            '    <linearGradient id="wfront" x1="86%" y1="28%" x2="32%" y2="82%">'
            '<stop offset="0%" stop-color="#74A0A3"/><stop offset="50%" stop-color="#355466"/>'
            '<stop offset="100%" stop-color="#1B2936"/></linearGradient>\n'
            "  </defs>\n"
            '  <g transform="translate(46 8) scale(0.165)">\n'
            f'    <path d="{MARK_PATHS["sun"]}" fill="url(#wsun)"/>\n'
            f'    <path d="{MARK_PATHS["back"]}" fill="url(#wback)"/>\n'
            f'    <path d="{MARK_PATHS["front"]}" fill="url(#wfront)"/>\n'
            "  </g>\n"
            f'  <path d="{wordmark_path}" fill="{text_fill}"/>\n'
            "</svg>\n"
        )
        (svg_dir / filename).write_text(lockup_svg, encoding="utf-8")


def save_png_and_ico_set(tile_1024: Image.Image, no_padding_dir: Path, full_set: bool) -> None:
    no_padding_dir.mkdir(parents=True, exist_ok=True)
    sizes = (512, 256, 128, 64, 48, 32, 16) if full_set else (512,)
    for sz in sizes:
        tile_1024.resize((sz, sz), LZ).save(no_padding_dir / f"{sz}x{sz}.png")
    ico_sizes = [(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    tile_1024.save(no_padding_dir / "icon.ico", format="ICO", sizes=ico_sizes)


def main() -> None:
    BRAND_DIR.mkdir(parents=True, exist_ok=True)
    oss_icon_bundle = ROOT / "app/channels/oss/icon/AppIcon.icon"
    local_icon_bundle = ROOT / "app/channels/local/icon/AppIcon.icon"

    write_icon_bundle(oss_icon_bundle)
    write_icon_bundle(local_icon_bundle)

    stub_bin, capture_bin, wordmark_bin = build_swift_tools()
    tile_1024 = capture_mac_glass_icon(oss_icon_bundle, stub_bin, capture_bin)

    # Save master brand icon for README & docs
    tile_1024.save(BRAND_DIR / "app-icon.png")

    # Save channel PNGs & Windows .ico files
    save_png_and_ico_set(
        tile_1024, ROOT / "app/channels/oss/icon/no-padding", full_set=True
    )
    save_png_and_ico_set(
        tile_1024, ROOT / "app/channels/local/icon/no-padding", full_set=False
    )

    # Save runtime Dock & bundled PNG icons
    for bundled_png in ("local.png", "blue.png", "dev.png"):
        tile_1024.save(ROOT / "app/assets/bundled/png" / bundled_png)

    for dock_png in ("warp_2.png", "local.png"):
        dock_path = ROOT / "app/DockTilePlugin/Resources" / dock_png
        if dock_path.parent.exists():
            tile_1024.save(dock_path)

    write_svg_brand_suite(wordmark_bin)
    print("Generated Warko icons, AppIcon.icon bundles, and SVG brand assets.")


if __name__ == "__main__":
    main()
