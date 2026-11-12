#!/usr/bin/env bash
# Regenerates logisoso92_custom.u8g2font: u8g2's logisoso92_tn glyph set plus 'C', 'F' and '°'.
#
# Uses the same otf2bdf/bdfconv settings u8g2 uses for logisoso92 (tools/font/build/build.c),
# so the digits match the stock u8g2_font_logisoso92_tn pixel for pixel.
#
# Needs: git, gcc, make, python3, freetype2 dev headers (pkg-config freetype2).
set -euo pipefail

U8G2_COMMIT=d6c8499c5f2707cac8eccd09fd8f677d12b17977
NAME=logisoso92_custom
# Stock "_n" map (space, '*' through ':') plus C (67), F (70) and ° (176).
GLYPHS='32,42-58>42,67,70,176'

out_dir=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

git -C "$work" init -q u8g2
git -C "$work/u8g2" remote add origin https://github.com/olikraus/u8g2.git
git -C "$work/u8g2" sparse-checkout set tools/font/bdfconv tools/font/otf2bdf tools/font/ttf
git -C "$work/u8g2" fetch -q --depth 1 --filter=blob:none origin "$U8G2_COMMIT"
git -C "$work/u8g2" checkout -q FETCH_HEAD
font_tools="$work/u8g2/tools/font"

make -s -C "$font_tools/bdfconv" bdfconv
gcc -O2 -w -o "$work/otf2bdf" \
    "$font_tools/otf2bdf/otf2bdf.c" "$font_tools/otf2bdf/remap.c" -I"$font_tools/otf2bdf" \
    $(pkg-config --cflags --libs freetype2)

"$work/otf2bdf" -a -r 72 -p 131 "$font_tools/ttf/Logisoso.ttf" -o "$work/$NAME.bdf" || true
test -s "$work/$NAME.bdf"

"$font_tools/bdfconv/bdfconv" -f 1 -b 0 -m "$GLYPHS" -n "$NAME" -o "$work/$NAME.c" "$work/$NAME.bdf"

python3 -I "$out_dir/c_font_to_bin.py" "$work/$NAME.c" "$NAME" "$out_dir/$NAME.u8g2font"
