#!/bin/sh
# Packs the MCP server for Node.js, as create3d.mcpb for Claude Desktop and create3d-mcp.tgz for npx.
# Usage: apps/create3d-mcp/build.sh [folder that apps/create3d-web/build.sh filled, default target/web]
# The packages are put into that folder.
set -eu
cd "$(dirname "$0")/../.."
web=$(cd "${1:-target/web}" && pwd)
out=target/mcp/package
target=wasm32-wasip1-threads
# A library gets no startup code by itself, and threads need it. The memory sizes are also in node/engine.js.
startup=$(rustc --print target-libdir --target $target)/self-contained/crt1-reactor.o
[ -f "$startup" ] || { echo "run once: rustup target add $target" >&2; exit 1; }
RUSTFLAGS="-C target-feature=+simd128 -C link-arg=$startup -C link-arg=--initial-memory=1073741824 -C link-arg=--max-memory=4294967296" \
  cargo build --release --target $target -p create3d-mcp --lib
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
for file in package manifest; do
  grep -q "\"version\": \"$version\"" "apps/create3d-mcp/node/$file.json" || { echo "$file.json is not at version $version" >&2; exit 1; }
done
rm -rf "$out"
mkdir -p "$out/page"
cp apps/create3d-mcp/node/*.js apps/create3d-mcp/node/*.json LICENSE-MIT LICENSE-APACHE "$out/"
cp asset/c3d-solid/fonts/OFL.txt "$out/Inter.LICENSE.txt"
cp target/$target/release/create3d_mcp.wasm "$out/create3d-mcp.wasm"
# The live page is the web page, without what only its public copy needs.
for file in index.html style.css create3d.wasm app.js ask.js chat.js create3d.js link.js live.js wasi.js worker.js; do
  cp "$web/$file" "$out/page/"
done
# The view in the chat must be a single file.
apps/create3d-web/node_modules/.bin/esbuild apps/create3d-mcp/node/view/view.js --bundle --minify --format=esm \
  --log-level=warning --outfile=target/mcp/view.js
node -e '
  const { readFileSync, writeFileSync } = require("fs");
  const [page, script, out] = process.argv.slice(1);
  const code = readFileSync(script, "utf8").replaceAll("</script", "<\\/script");
  writeFileSync(out, readFileSync(page, "utf8").replace(`<script type="module" src="view.js"></script>`, () => `<script type="module">${code}</script>`));
' apps/create3d-mcp/node/view/index.html target/mcp/view.js "$out/view.html"
grep -q "ui/initialize" "$out/view.html"
rm -f "$web/create3d.mcpb"
(cd "$out" && zip -qr -X "$web/create3d.mcpb" .)
tar -czf "$web/create3d-mcp.tgz" -C target/mcp package
ls -l "$web/create3d.mcpb" "$web/create3d-mcp.tgz"
