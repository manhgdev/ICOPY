#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
mkdir -p assets/icons

# 1. Render master 1024x1024 PNG using macOS CoreGraphics (anti-aliased vector rendering)
swift - <<'SWIFT'
import AppKit
import CoreGraphics

let size = 1024
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: size,
    pixelsHigh: size,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
)!
rep.size = NSSize(width: size, height: size)

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext
ctx.setAllowsAntialiasing(true)
ctx.setShouldAntialias(true)

// Rounded-square squircle background with blue -> cyan -> mint gradient
let inset: CGFloat = 48
let rect = CGRect(x: inset, y: inset, width: CGFloat(size) - inset * 2, height: CGFloat(size) - inset * 2)
let bgPath = CGPath(roundedRect: rect, cornerWidth: 224, cornerHeight: 224, transform: nil)
ctx.saveGState()
ctx.addPath(bgPath)
ctx.clip()

let cs = CGColorSpaceCreateDeviceRGB()
let colors = [
    CGColor(red: 0.145, green: 0.388, blue: 0.922, alpha: 1.0), // #2563EB
    CGColor(red: 0.055, green: 0.647, blue: 0.914, alpha: 1.0), // #0EA5E9
    CGColor(red: 0.063, green: 0.725, blue: 0.506, alpha: 1.0), // #10B981
] as CFArray
let grad = CGGradient(colorsSpace: cs, colors: colors, locations: [0.0, 0.52, 1.0])!
ctx.drawLinearGradient(
    grad,
    start: CGPoint(x: inset, y: CGFloat(size) - inset),
    end: CGPoint(x: CGFloat(size) - inset, y: inset),
    options: []
)
ctx.restoreGState()

// Interlocking link icon (2 rotated pill capsules with crisp cutout)
ctx.saveGState()
ctx.translateBy(x: 512, y: 512)
ctx.rotate(by: -.pi / 4)
ctx.setShadow(offset: CGSize(width: 0, height: -18), blur: 28, color: CGColor(red: 0.06, green: 0.09, blue: 0.16, alpha: 0.22))
ctx.setStrokeColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
ctx.setLineWidth(76)
ctx.setLineCap(.round)
ctx.setLineJoin(.round)

let link1 = CGPath(roundedRect: CGRect(x: -240, y: -96, width: 290, height: 192), cornerWidth: 96, cornerHeight: 96, transform: nil)
let link2 = CGPath(roundedRect: CGRect(x: -50, y: -96, width: 290, height: 192), cornerWidth: 96, cornerHeight: 96, transform: nil)
ctx.addPath(link1)
ctx.strokePath()
ctx.addPath(link2)
ctx.strokePath()
ctx.restoreGState()

NSGraphicsContext.restoreGraphicsState()

let pngData = rep.representation(using: .png, properties: [:])!
try! pngData.write(to: URL(fileURLWithPath: "assets/icons/icopy-1024.png"))
SWIFT

# 2. Generate standard PNG sizes
sips -z 512 512 assets/icons/icopy-1024.png --out assets/icons/icopy-512.png >/dev/null
sips -z 256 256 assets/icons/icopy-1024.png --out assets/icons/icopy-256.png >/dev/null

# 3. Build macOS .icns via iconutil
iconset=$(mktemp -d)/icopy.iconset
mkdir -p "$iconset"
for sz in 16 32 128 256 512; do
  sips -z "$sz" "$sz" assets/icons/icopy-1024.png --out "$iconset/icon_${sz}x${sz}.png" >/dev/null
  dbl=$((sz * 2))
  sips -z "$dbl" "$dbl" assets/icons/icopy-1024.png --out "$iconset/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o assets/icons/icopy.icns
rm -rf "$(dirname "$iconset")"

# 4. Build multi-size Windows .ico (PNG-in-ICO format: 16, 24, 32, 48, 64, 128, 256)
python3 - <<'PY'
import struct, subprocess, tempfile
from pathlib import Path

sizes = [16, 24, 32, 48, 64, 128, 256]
images = []
with tempfile.TemporaryDirectory() as tmp:
    for s in sizes:
        out = Path(tmp) / f"{s}.png"
        subprocess.run(["sips", "-z", str(s), str(s), "assets/icons/icopy-1024.png", "--out", str(out)],
                       check=True, stdout=subprocess.DEVNULL)
        images.append((s, out.read_bytes()))

header = struct.pack("<HHH", 0, 1, len(images))
offset = 6 + 16 * len(images)
entries = bytearray()
blob = bytearray()
for s, data in images:
    dim = 0 if s >= 256 else s
    entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
    blob += data
    offset += len(data)

Path("assets/icons/icopy.ico").write_bytes(header + entries + blob)
PY

# 5. Generate Android Phone & Wear OS mipmap PNGs
for module in phone watch; do
  res="android/${module}/src/main/res"
  for pair in mdpi:48 hdpi:72 xhdpi:96 xxhdpi:144 xxxhdpi:192; do
    density=${pair%%:*}
    px=${pair##*:}
    dir="${res}/mipmap-${density}"
    mkdir -p "$dir"
    sips -z "$px" "$px" assets/icons/icopy-1024.png --out "${dir}/ic_launcher.png" >/dev/null
    cp "${dir}/ic_launcher.png" "${dir}/ic_launcher_round.png"
  done
done

echo "Generated all ICOPY icons successfully."
