#!/bin/sh
# Compare MATTU lossy with MP3 (LAME) and Opus on one WAV at several bitrates,
# with the NMR meter at long (2048) and short (256) frames.
# Usage: sh tools/lossy_eval.sh clip.wav [workdir]     (needs ffmpeg, numpy)
set -e
W=$1; D=${2:-/tmp/lossy_eval}; mkdir -p "$D"
B=$(dirname "$0")/../target/release/mattu-audio
for k in 96 128 192; do
  ffmpeg -loglevel error -y -i "$W" -c:a libmp3lame -b:a ${k}k "$D/e.mp3" && ffmpeg -loglevel error -y -i "$D/e.mp3" "$D/mp3_$k.wav"
  ffmpeg -loglevel error -y -i "$W" -c:a libopus -b:a ${k}k "$D/e.opus" && ffmpeg -loglevel error -y -i "$D/e.opus" -ar 44100 "$D/opus_$k.wav"
  "$B" lc "$W" "$D/e.mal" $k > "$D/mal_$k.log" && "$B" ld "$D/e.mal" "$D/mal_$k.wav" > /dev/null
  echo "$k kbps: mp3 $(stat -c%s "$D/e.mp3")  opus $(stat -c%s "$D/e.opus")  mal $(stat -c%s "$D/e.mal") bytes"
done
python3 -I - "$W" "$D" <<'PY'
import sys
sys.path.insert(0, sys.argv[0] and __import__('os').path.dirname(__import__('os').path.abspath('tools/nmr_meter.py')))
import nmr_meter as m
ref, sr = m.load(sys.argv[1]); D = sys.argv[2]
print(f"{'file':14} {'NMR long':>9} {'bad long':>9} {'NMR short':>10} {'bad short':>10}")
for k in (96, 128, 192):
    for c in ('mp3', 'opus', 'mal'):
        d, _ = m.load(f"{D}/{c}_{k}.wav"); r, dd, _ = m.align(ref, d)
        a = m.meter(r, dd, sr); b = m.meter(r, dd, sr, N=256)
        print(f"{c+' '+str(k):14} {a[0]:8.2f}  {a[1]:7.1f}%  {b[0]:9.2f}  {b[1]:8.1f}%")
PY
