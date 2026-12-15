# Status (2026-12-15)

Read this first when resuming. Measured numbers are in the README.

## Current best

**v4 (`MAU4`)**: 26,396,978 bytes on Loser (67.08% of the WAV). FLAC -8: 27,247,707 (69.24%). **3.1% smaller than FLAC.** Round trip is byte-identical on all test files.

Compress 17 s, decompress 11.7 s on Loser (3:43 of audio, so ~19x real time).

Pipeline: stereo mode per frame -> LPC 1-8 per frame -> LMS 512 -> LMS 16 -> cross-channel LMS 16 -> stage-3 mixer -> context-mixing coder.

## Player (done)

- `mattu-audio play file.mau`: streams to ffplay/aplay/paplay while decoding (afplay on macOS via a temp file).
- `player/mattu-player.html`: browser player, decoder in WebAssembly (`src/wasm.rs`, ~63 kB), ~13x real time in a Web Worker.
  Rebuild with `sh player/build.sh` after any codec change, or the page will reject new files.
- `codec::StreamDecoder` decodes frame by frame with a running CRC; `decompress` uses it.

## Test files (git-ignored)

- `data/loser.wav`: Loser (Tame Impala), from the user's CD-quality FLAC. Make it with
  `ffmpeg -i "01 Loser (Tame Impala).flac" -map 0:a -c:a pcm_s16le data/loser.wav`
- `data/loser60.wav`: seconds 60-120 of it, for quick tuning (~4 s per run):
  `ffmpeg -ss 60 -t 60 -i data/loser.wav -c:a pcm_s16le data/loser60.wav`. v4: 7,258,673 bytes.
- Quick-check tracks: Creative Commons Ogg files from `https://raw.githubusercontent.com/librosa/data/main/audio/`
  (`Kevin_MacLeod_-_Vibe_Ace.ogg`, `admiralbob77_-_Choice_-_Drum-bass.ogg`, `sorohanro_-_solo-trumpet-06.ogg`,
  `Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).ogg`), converted with ffmpeg to 44.1 kHz 16-bit.
  They are 22 kHz mono originals, so they are much easier than Loser. Loser is the number that counts.

## Next ideas, in order

1. **Second long filter / two filter speeds:** e.g. a 2048-tap slow filter next to the 512-tap one; more inputs to the stage-3 mixer.
2. **Context for the coder from the predictors:** e.g. the size of the LMS correction, or the stage-3 mixer's recent error, as context for the bucket model.
3. **Encoder speed:** skip predictors that cannot win.
4. **Seek points** for the player: reset the models every N frames (costs size; measure it) so playback can start in the middle of a long file without decoding from the start.
5. Repetition prediction only if we test music with exact loops (`tools/repetition_probe.py` first).
