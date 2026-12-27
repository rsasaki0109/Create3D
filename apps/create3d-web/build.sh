#!/bin/sh
# Builds the web page into a folder that any static web server can serve.
# Usage: apps/create3d-web/build.sh [output folder, default target/web]
# Needs once: rustup target add wasm32-wasip1
set -eu
cd "$(dirname "$0")/../.."
out=${1:-target/web}
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-wasip1 -p create3d-web
mkdir -p "$out/recipes"
cp apps/create3d-web/site/* "$out/"
cp samples/recipes/*.json "$out/recipes/"
cp target/wasm32-wasip1/release/create3d_web.wasm "$out/create3d.wasm"
echo "Built $out"
