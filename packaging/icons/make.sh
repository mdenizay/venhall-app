#!/bin/sh
# Uygulama ikonlarını web favicon'undaki eşkenar dörtgenden üretir.
# Gerekenler: rsvg-convert (librsvg), python3; .icns için macOS'un iconutil'i.
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# $1: dosya, $2: kenar boşluğu (1024'lük tuvalde), $3: köşe yarıçapı
svg() {
  side=$((1024 - 2 * $2))
  scale=$(python3 -c "print($side / 824 * 17)")
  cat > "$1" <<SVG
<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <rect x="$2" y="$2" width="$side" height="$side" rx="$3" fill="#1a1b1f"/>
  <path transform="translate(512 512) scale($scale) translate(-16 -16)" fill="#6c5ce7" d="M16 2.5 29.5 16 16 29.5 2.5 16z"/>
</svg>
SVG
}
svg "$tmp/mac.svg" 100 185   # macOS ikon ızgarası
svg "$tmp/flat.svg" 32 210   # Windows ve genel

render() { rsvg-convert -w "$2" -h "$2" "$1" -o "$3"; }

render "$tmp/flat.svg" 1024 icon.png

mkdir "$tmp/icon.iconset"
for size in 16 32 128 256 512; do
  render "$tmp/mac.svg" "$size" "$tmp/icon.iconset/icon_${size}x${size}.png"
  render "$tmp/mac.svg" $((size * 2)) "$tmp/icon.iconset/icon_${size}x${size}@2x.png"
done
if command -v iconutil >/dev/null; then
  iconutil -c icns "$tmp/icon.iconset" -o icon.icns
fi

for size in 16 24 32 48 64 128 256; do render "$tmp/flat.svg" "$size" "$tmp/ico-$size.png"; done
# PNG girdili .ico (Vista ve sonrası).
python3 - "$tmp" <<'PY'
import struct, sys
sizes = [16, 24, 32, 48, 64, 128, 256]
blobs = [open(f"{sys.argv[1]}/ico-{s}.png", "rb").read() for s in sizes]
offset = 6 + 16 * len(sizes)
out = struct.pack("<HHH", 0, 1, len(sizes))
for size, blob in zip(sizes, blobs):
    out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), offset)
    offset += len(blob)
open("icon.ico", "wb").write(out + b"".join(blobs))
PY
