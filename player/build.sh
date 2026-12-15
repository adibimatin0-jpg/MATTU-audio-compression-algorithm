#!/bin/sh
# Build the browser player: compiles the decoder to WebAssembly and inlines
# it into one self-contained page, player/mattu-player.html.
#   rustup target add wasm32-unknown-unknown   (once)
#   sh player/build.sh                 (no demo)
#   sh player/build.sh demo.mau out.html   (with a demo track inlined)
set -e
cd "$(dirname "$0")/.."
cargo build --release --lib --target wasm32-unknown-unknown
WASM=target/wasm32-unknown-unknown/release/mattu_audio.wasm
OUT=${2:-player/mattu-player.html}
python3 - "$WASM" "$OUT" "$1" <<'PY'
import base64, sys
b64 = lambda p: base64.b64encode(open(p, 'rb').read()).decode() if p else ''
page = open('player/player.html').read()
assert '__WASM_BASE64__' in page and '__DEMO_BASE64__' in page
page = page.replace('__WASM_BASE64__', b64(sys.argv[1])).replace('__DEMO_BASE64__', b64(sys.argv[3]))
open(sys.argv[2], 'w').write(page)
PY
cp "$WASM" player/mattu_audio.wasm
echo "built $OUT ($(wc -c < "$OUT") bytes)"
