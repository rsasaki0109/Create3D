#!/bin/sh
# Packs the MCP server for Node.js, as create3d.mcpb for Claude Desktop and create3d-mcp.tgz for npx.
# Usage: apps/create3d-mcp/build.sh [folder that apps/create3d-web/build.sh filled, default target/web]
# The packages are put into that folder.
set -eu
cd "$(dirname "$0")/../.."
web=$(cd "${1:-target/web}" && pwd)
out=target/mcp/package
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-wasip1 -p create3d-mcp --lib
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
for file in package manifest; do
  grep -q "\"version\": \"$version\"" "apps/create3d-mcp/node/$file.json" || { echo "$file.json is not at version $version" >&2; exit 1; }
done
rm -rf "$out"
mkdir -p "$out/page"
cp apps/create3d-mcp/node/*.js apps/create3d-mcp/node/*.json LICENSE-MIT LICENSE-APACHE "$out/"
cp target/wasm32-wasip1/release/create3d_mcp.wasm "$out/create3d-mcp.wasm"
# The live page is the web page, without what only its public copy needs.
for file in index.html style.css create3d.wasm app.js ask.js chat.js create3d.js link.js live.js wasi.js worker.js; do
  cp "$web/$file" "$out/page/"
done
rm -f "$web/create3d.mcpb"
(cd "$out" && zip -qr -X "$web/create3d.mcpb" .)
tar -czf "$web/create3d-mcp.tgz" -C target/mcp package
ls -l "$web/create3d.mcpb" "$web/create3d-mcp.tgz"
