# Status (2026-12-15)

Read this first when resuming. Measured numbers are in the README.

## Current best

**v5 (`MAU5`)**: 26,316,948 bytes on Loser (66.88% of the WAV). Round trip is byte-identical on all test files.

| Codec on Loser | Size | vs MATTU v5 |
|---|---|---|
| FLAC -8 | 27,247,707 | MATTU 3.4% smaller |
| TTA | 26,894,671 | MATTU 2.1% smaller |
| WavPack, highest setting | 26,752,017 | MATTU 1.6% smaller |

Compress 14 s, decompress 11.4 s on Loser (3:43 of audio, ~20x real time).

Pipeline: stereo mode per frame -> LPC 1-8 per frame -> LMS 512 -> 16 -> 4 -> 2 -> cross-channel LMS 16 -> stage-3 mixer -> context-mixing coder.

**On Loser the design is close to its limit:** in v5, 9 of 10 ideas were worse or within ±0.05% (README). The low bits and sign cost 1 bit each, i.e. they are the recording's noise.

## Player (done)

- `mattu-audio play file.mau`: streams to ffplay/aplay/paplay while decoding (afplay on macOS via a temp file).
- `player/mattu-player.html`: browser player, decoder in WebAssembly (`src/wasm.rs`, ~63 kB), ~13x real time in a Web Worker.
  Rebuild with `sh player/build.sh` after any codec change, or the page will reject new files.
- `codec::StreamDecoder` decodes frame by frame with a running CRC; `decompress` uses it.

## Test files (git-ignored)

- `data/loser.wav`: Loser (Tame Impala), from the user's CD-quality FLAC. Make it with
  `ffmpeg -i "01 Loser (Tame Impala).flac" -map 0:a -c:a pcm_s16le data/loser.wav`
- `data/loser60.wav`: seconds 60-120 of it, for quick tuning (~4 s per run):
  `ffmpeg -ss 60 -t 60 -i data/loser.wav -c:a pcm_s16le data/loser60.wav`. v5: 7,237,465 bytes.
- Quick-check tracks: Creative Commons Ogg files from `https://raw.githubusercontent.com/librosa/data/main/audio/`
  (`Kevin_MacLeod_-_Vibe_Ace.ogg`, `admiralbob77_-_Choice_-_Drum-bass.ogg`, `sorohanro_-_solo-trumpet-06.ogg`,
  `Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).ogg`), converted with ffmpeg to 44.1 kHz 16-bit.
  They are 22 kHz mono originals, so they are much easier than Loser. Loser is the number that counts.

## Next ideas, in order

1. **More real test music** (other genres: acoustic, classical, electronic with exact loops). Loser alone can over-fit the tuning, and quieter music has more structure left to find.
2. **Seek points** for the player: reset the models every N frames (costs size; measure it) so playback can start in the middle of a long file without decoding from the start.
3. Encoder speed: skip predictors that cannot win.
4. Repetition prediction, only for music with exact loops (`tools/repetition_probe.py` first).

## Lossy format `.mal` (MAL2), started 2026-12-15

- `mattu-audio lc in.wav out.mal [kbps]`, `mattu-audio ld in.mal out.wav`. Code in `src/lossy/`.
- Loser, full song, by `tools/nmr_meter.py`: MATTU 112 kbps beats MP3 128 on all four measures (13% smaller); 104 kbps is about even (19% smaller). Opus is still better at 96-128 kbps.
- **Not confirmed by listening yet.** Next: a blind listening test by the user (ABX), then more music.
- The browser player plays `.mal` too (`LossyStream` decodes block by block; the wasm interface picks the format by its magic bytes). Checked: same samples as `mattu-audio ld`.
- **Plan to beat Opus: [`docs/LOSSY_PLAN.md`](docs/LOSSY_PLAN.md).**
- Tuning clip: `data/loser60.wav` (seconds 60-120). Validation: `data/loser_first60.wav` (`ffmpeg -t 60 -i data/loser.wav -c:a pcm_s16le data/loser_first60.wav`).
