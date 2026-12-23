#!/bin/sh
# Rebuilds assets/icons.png (one row of white 96 px icons) and assets/icon-256.png.
# Needs rsvg-convert and ImageMagick. The order must match `Icon` in src/icons.rs.
set -eu
cd "$(dirname "$0")"
work=$(mktemp -d)
n=100
for name in mouse-pointer-2 square-dashed circle-dashed lasso wand-sparkles brush pencil \
    eraser spray-can paint-bucket pipette type shapes crop hand file-plus folder-open save \
    undo-2 redo-2 search eye eye-off plus copy-plus arrow-up arrow-down merge trash-2 \
    zoom-in zoom-out arrow-left-right; do
    sed 's/currentColor/#fff/; s/stroke-width="2"/stroke-width="1.8"/' "icons/$name.svg" |
        rsvg-convert -w 96 -h 96 -o "$work/$n.png"
    n=$((n + 1))
done
magick "$work"/*.png +append -strip -colorspace sRGB PNG32:../assets/icons.png
rsvg-convert -w 256 -h 256 app-icon.svg -o ../assets/icon-256.png
rm -r "$work"
