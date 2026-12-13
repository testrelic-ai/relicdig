#!/usr/bin/env bash
# Assemble the GitHub Pages site into a new or empty folder (default: _site at
# the repo root). Used by .github/workflows/pages.yml and for local previews.
# It never deletes anything: pick a fresh folder for each preview.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/_site}"
if [ -e "$out" ] && [ -n "$(ls -A "$out")" ]; then
  echo "$out is not empty; build into a new or empty folder" >&2
  exit 2
fi
mkdir -p "$out/images" "$out/assets" "$out/demo"
cp -R "$root/site/public/." "$out/"
cp "$root"/docs/images/*.png "$out/images/"
cp "$root"/docs/assets/*.svg "$out/assets/"
cp -R "$root/site/demo/." "$out/demo/"
# The demo report always uses the current report template.
cp "$root/assets/report/report.html" "$out/demo/report/index.html"
cp "$root/llms.txt" "$out/llms.txt"
touch "$out/.nojekyll"
echo "site built in $out"
