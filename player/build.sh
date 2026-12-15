#!/bin/sh
# Build the browser player: compiles the decoder to WebAssembly and inlines
# it into one self-contained page, player/mattu-player.html.
#   rustup target add wasm32-unknown-unknown   (once)
#   sh player/build.sh
set -e
cd "$(dirname "$0")/.."
cargo build --release --lib --target wasm32-unknown-unknown
WASM=target/wasm32-unknown-unknown/release/mattu_audio.wasm
python3 - "$WASM" <<'PY'
import base64, sys
wasm = base64.b64encode(open(sys.argv[1], 'rb').read()).decode()
page = open('player/player.html').read()
assert '__WASM_BASE64__' in page
open('player/mattu-player.html', 'w').write(page.replace('__WASM_BASE64__', wasm))
PY
cp "$WASM" player/mattu_audio.wasm
echo "built player/mattu-player.html ($(wc -c < player/mattu-player.html) bytes)"
