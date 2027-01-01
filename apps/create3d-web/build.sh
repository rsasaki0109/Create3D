#!/bin/sh
# Builds the web page into a folder that any static web server can serve.
# Usage: apps/create3d-web/build.sh [output folder, default target/web]
# Needs Node.js, and once: rustup target add wasm32-wasip1
set -eu
cd "$(dirname "$0")/../.."
out=${1:-target/web}
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-wasip1 -p create3d-web
# The API client becomes one file served from here, so the page runs no other site's code.
npm ci --prefix apps/create3d-web --ignore-scripts --no-audit --no-fund --silent
mkdir -p "$out/recipes"
(cd apps/create3d-web && node_modules/.bin/esbuild @anthropic-ai/sdk --bundle --minify \
  --format=esm --platform=browser --log-level=warning) > "$out/anthropic.js"
cp apps/create3d-web/node_modules/@anthropic-ai/sdk/LICENSE "$out/anthropic.LICENSE.txt"
cp asset/c3d-solid/fonts/OFL.txt "$out/Inter.LICENSE.txt"
cp apps/create3d-mcp/src/recipe-reference.md "$out/"
cp apps/create3d-web/site/* "$out/"
cp samples/recipes/*.json "$out/recipes/"
cp target/wasm32-wasip1/release/create3d_web.wasm "$out/create3d.wasm"
echo "Built $out"
