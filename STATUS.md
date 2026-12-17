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

- `data/realset`: four 20 s clips of freely licensed real recordings (MAESTRO concert piano, Groove drums), never used for tuning.
  Rebuild with `python3 tools/fetch_realset.py` (reads only the needed tracks from the public zips on storage.googleapis.com).
  MAL5 vs Opus at the same size, NSIM: 64 kbps 0.9882 vs 0.9896, 80: 0.9936 vs 0.9942, 96: 0.9962 vs 0.9959, 128: 0.9982 vs 0.9975.
  The weak spot is 4-10 kHz on quiet piano (not the replication). Zenodo (MUSDB18, MedleyDB) refuses downloads from the cloud machine,
  so pop/rock mixes with vocals still have to come from the user's own files.

- `data/podset`: three 30 s podcast-style mono speech clips (EARS speech, -16 LUFS, one with a music bed). Rebuild with
  `python3 tools/fetch_podset.py` (needs ffmpeg). Speech mode below 64 kbps (format version 6; settings in `low_rate_for` and
  `split_for`): MATTU vs Opus NSIM 16: 0.9326 vs 0.9356, 24: 0.9535 vs 0.9591, 32: 0.9671 vs 0.9671, 48: 0.9817 vs 0.9768.
  Version 7 (after a listening test: buzzy "f"/"ch"): hiss detection and a copy limit for the treble rebuild; buzz measured by
  `tools/fric_meter.py` (comb at 24 kbps 0.40 -> 0.01, Opus 0.00). NSIM 16/24 kbps now 0.9296/0.9509.
  Listening test 2026-12-17: fricatives clean at 16 and 24 kbps (before the fix: noisy at both).
  Listening test 2026-12-17 #2: a small vibration on voices = copied harmonics off the voice's pitch. Below 40 kbps no copy any more
  (split 3 kHz at 16, 4.5 kHz at 24-32, noise above); `tools/rough_meter.py` "harm" 16 kbps 0.105 -> 0.232 (Opus 0.402).
  Listening test 2026-12-17 #3: vibration gone.
  Pitch tools (version 8, off by default): pitch pre/post-filter and harmonic fill noise. Neither beats the default by NSIM or harm;
  hole fill under the coded band (nf_hz 2000) raises NSIM at 16 kbps 0.9194 -> 0.9259 but lowers harm. Listening test 2026-12-17 #4 picked hole fill + harmonic fill noise (D); default below 40 kbps since then
  (podcast-test-5: A current, B hole fill, C + pitch filter, D + harmonic noise).
  Next for speech: scale factors are now the biggest side cost (LPC envelope?), and a pitch predictor.

## Next ideas, in order

1. **More real test music**: piano and drums added (`data/realset`); still missing pop/rock mixes with vocals and electronic music. Loser alone can over-fit the tuning, and quieter music has more structure left to find.
2. **Seek points** for the player: reset the models every N frames (costs size; measure it) so playback can start in the middle of a long file without decoding from the start.
3. Encoder speed: skip predictors that cannot win.
4. Repetition prediction, only for music with exact loops (`tools/repetition_probe.py` first).

## Lossy format `.mal` (MAL2), started 2026-12-15

- `mattu-audio lc in.wav out.mal [kbps]`, `mattu-audio ld in.mal out.wav`. Code in `src/lossy/`.
- Loser, full song, by `tools/nmr_meter.py`: MATTU 112 kbps beats MP3 128 on all four measures (13% smaller); 104 kbps is about even (19% smaller). Opus is still better at 96-128 kbps.
- **Not confirmed by listening yet.** Next: a blind listening test by the user (ABX), then more music.
- The browser player plays `.mal` too (`LossyStream` decodes block by block; the wasm interface picks the format by its magic bytes). Checked: same samples as `mattu-audio ld`.
- **Plan to beat Opus: [`docs/LOSSY_PLAN.md`](docs/LOSSY_PLAN.md).**
- 2026-12-16, phase 0 done: `tools/sim_meter.py` (NSIM), `tools/make_testset.py`, `tools/eval_set.py --match`, `tools/abx_kit.py`. Phase 1 done: noise filling, format MAL3 (decoder still reads MAL2). Results in the README. On real music MAL3 is still about one bitrate step behind Opus by NSIM (ahead by NMR).
- Next: phase 2 (high-band replication), and energy-exact bands (MATTU's band levels wobble ~0.6 dB over time above 4 kHz, Opus's ~0.35 dB). Both need ears to confirm: a blind kit MAL3 vs Opus at the same size is waiting for the user.
- 2026-12-16, phase 2 done: high-band replication, format MAL4 (decoder still reads MAL2 and MAL3). By NSIM on real music at Opus's file size: tie at 64 and 128 kbps, slightly behind at 80 and 96 (0.9925 vs 0.9938, 0.9952 vs 0.9957); ahead on all synthetic clips. Tried and not kept: noise instead of a copy for noise-like high bands (worse everywhere), patches of split/2, /3, /1.5, /1 (split/4 best, split/6 equal).
- Not confirmed by ear yet. Listening kit 3 (MAL4 vs Opus 96, same size) is with the user.
- Next ideas: phase 3 (stereo), phase 4 (trellis quantization, two-pass rate control), phase 5 (more coder contexts). The remaining gap is in the high and air regions at 80-96 kbps.
- 2026-12-16, phases 3-4: encoder retune only (format unchanged): tilt_low 15, tilt_high 3, tone_off 11, noise_off 8. Validated on `data/valset` (unseen): beats Opus at 64-128 kbps on average, tie on the unseen Loser clips. Intensity stereo and RDO quantization were built, measured no gain or worse, and removed (see README).
- Goal 1 (80 kbps as good as Opus 96) is still open: on unseen music, retuned 80 kbps = 0.9942, Opus 96 = 0.9950.
- Next options: phase 5 (coder contexts: pure bit savings, every % counts now), TNS for pre-echo, better replication (time envelope inside long blocks). More real test music would help most: four real clips is thin.
- 2026-12-16, phase 5 done: format MAL5 (coder model only; reads 2-5). About 1.0% smaller on real music at the same quantization, about 3% on synthetic; NSIM on unseen music +0.0001-0.0002 (64: 0.9916, 80: 0.9943, 96: 0.9959, 128: 0.9981; Opus 0.9889, 0.9929, 0.9950, 0.9974). Tried and not kept: predicting a step from the last block's step directly (worse), counters that adapt faster, faster mixers.
- Lesson: `cargo build --release --examples` does not rebuild the `mattu-audio` binary. Run plain `cargo build --release` before any CLI measurement.
- Encoder knobs for experiments: `MAL_TUNE="nf_hz=6000,inner_gain=0,nf_gain=1,pns=1,air=1,inner_hz=2000,copy=1,split=0,nmode=0,rnd=0.38,tilt_low=15,tilt_high=3,fwd=0.8,ms_bias=1,tone_off=11,noise_off=8"` (defaults shown; split=0 means by bitrate).
- Tuning clip: `data/loser60.wav` (seconds 60-120). Validation: `data/loser_first60.wav` (`ffmpeg -t 60 -i data/loser.wav -c:a pcm_s16le data/loser_first60.wav`).
