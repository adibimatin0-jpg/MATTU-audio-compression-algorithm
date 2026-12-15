# MATTU Audio Compression Algorithm

A **lossless** audio codec written in Rust. A file compressed with it decodes to exactly the same samples as the original WAV, bit for bit. Nothing is lost in quality.

This is the audio sister project of [MATTU Compression Algorithm](https://github.com/adibimatin0-jpg/MATTU-Compression-Algorithm) (a context-mixing text compressor). It reuses that project's main idea: predict well, then let an arithmetic coder store only the surprise.

## Goal

| | Size of a 10 MB WAV (typical music) |
|---|---|
| zip / xz | ~9 MB |
| FLAC -8 | ~5-6 MB |
| Monkey's Audio / OptimFROG (best known) | ~4.5-5.5 MB |
| **MATTU Audio target** | **beat FLAC, get close to OptimFROG** |

These are typical figures from the field, not our measurements yet. Real numbers go into the results table once we have them.

Lossless audio has a hard floor: the lowest bits of each sample are mostly recording noise, and noise cannot be compressed. For most music, 45-60% of the WAV size is the realistic range.

## How it works (short version)

```
WAV samples ─► stereo decorrelation ─► prediction ─► residual ─► context-mixing coder ─► .mau file
```

1. **Stereo decorrelation:** left and right are almost the same, so code `mid` and `side` instead.
2. **Prediction:** several predictors (LPC plus adaptive LMS filters) guess the next sample from the previous ones.
3. **Residual:** only the error `actual - predicted` is stored. It is small.
4. **Entropy coding:** a context-mixing model plus a binary arithmetic coder stores the residuals in close to the minimum number of bits.

Decoding runs the same steps backwards. All math is integer only, so every machine decodes to exactly the same output.

The full design is in [docs/ALGORITHM.md](docs/ALGORITHM.md). The current state and next steps are in [STATUS.md](STATUS.md).

## Use

```
cargo build --release
cargo test --release
mattu-audio c input.wav output.mau     # compress
mattu-audio d output.mau restored.wav  # decompress (checks CRC-32 of the whole file)
mattu-audio play output.mau            # play while decoding
mattu-audio info input.wav             # show the WAV format (or a .mau file's)
```

Input: 16-bit PCM WAV, any sample rate, any number of channels. To test a FLAC or MP3, convert it first: `ffmpeg -i song.flac -map 0:a -c:a pcm_s16le song.wav`.

## Player

Two ways to listen to a `.mau` file. Both start playing at once and decode while they play; neither writes a WAV to disk.

**Browser:** open [`player/mattu-player.html`](player/mattu-player.html) (one self-contained file, works offline and from `file://`) and drop a `.mau` file on it. The decoder is this crate compiled to WebAssembly and runs in a Web Worker, about 13x faster than real time, so a song is fully decoded in a few seconds while it already plays. The page shows:

- the waveform, painted as decoding moves along; click or drag to seek (seeking past the decoded part waits for the decoder);
- a strip with the bitrate of every coded frame (how hard each part of the song was to compress);
- size against the WAV, average bitrate, decoding speed;
- the CRC-32 check at the end: **Bit-exact** means the decoded audio and WAV header are identical to the original file.

Keys: Space play/pause, left/right arrows 5 s. Rebuild after codec changes with `sh player/build.sh` (needs `rustup target add wasm32-unknown-unknown`). `player/player.html` is the source; the build inlines `mattu_audio.wasm` into `mattu-player.html`. `sh player/build.sh demo.mau out.html` also inlines a demo track (make one with `tools/make_demo.py`); a `demo.mau` served next to the page works too.

**Command line:** `mattu-audio play song.mau` streams the decoded WAV into `ffplay`, `aplay` or `paplay`, whichever is installed (on macOS it decodes to a temporary file for `afplay`). Set `MATTU_PLAYER` to use another program that reads a WAV on stdin, e.g. `MATTU_PLAYER="mpv -"`. The CRC is checked when decoding ends.

Both use `codec::StreamDecoder`, which decodes one 4096-sample frame at a time and computes the CRC as it goes; `decompress` is built on it too. The format has no seek points yet, so the decoder always starts at the beginning: seeking is instant inside the decoded part.

## Results

Sizes in bytes. Every MATTU file was decoded and compared byte for byte with the original WAV.

| File | WAV | xz -9e | FLAC -8 | MATTU v1 | MATTU v2 | MATTU v3 | MATTU v4 | **MATTU v5** |
|---|---|---|---|---|---|---|---|---|
| **Loser (Tame Impala), CD rip, 3:43** | 39,349,762 | 37,457,276 (95.2%) | 27,247,707 (69.2%) | 28,168,337 (71.6%) | 27,085,942 (68.8%) | 26,936,744 (68.5%) | 26,396,978 (67.1%) | **26,316,948 (66.9%)** |
| vibe_ace (Kevin MacLeod) | 10,841,422 | 3,343,504 | 1,513,417 | 2,221,913 | 1,439,521 | 1,372,678 | 1,333,778 | **1,322,672** |
| brahms_strings | 8,087,118 | 2,842,272 | 1,410,449 | 2,206,062 | 1,360,883 | 1,332,596 | 1,262,652 | **1,262,356** |
| drum_bass (admiralbob77) | 4,414,662 | 1,175,828 | 646,722 | 1,001,072 | 619,800 | 598,136 | 583,639 | **576,955** |
| trumpet_mono (sorohanro) | 470,482 | 250,788 | 122,385 | 128,246 | 108,581 | 103,685 | 99,588 | **99,372** |

Other lossless codecs (ffmpeg's encoders; WavPack at its highest setting, `-compression_level 8`):

| File | TTA | WavPack | **MATTU v5** |
|---|---|---|---|
| **Loser** | 26,894,671 | 26,752,017 | **26,316,948** (1.6% smaller than WavPack) |
| vibe_ace | 1,842,264 | 2,028,267 | **1,322,672** |
| brahms_strings | 1,730,254 | 1,787,069 | **1,262,356** |
| drum_bass | 780,430 | 845,887 | **576,955** |
| trumpet_mono | 114,485 | 111,749 | **99,372** |

Monkey's Audio and OptimFROG were not available to test.

- The **Loser** row is the real benchmark: a true lossless CD source. Modern loud masters like this one are hard to compress; ~70% is normal for them.
- The other four are Creative Commons tracks from [librosa's sample data](https://github.com/librosa/data). They were decoded from lossy Ogg files, and they are 22 kHz mono originals converted to 44.1 kHz stereo, so the two channels are identical and there is nothing above 11 kHz. That makes them unusually easy. Use them for quick checks, not as the headline number.
- The music files are not in this repo (copyright and size).

### Versions

- **v1 (2026-12-15)**, format `MAU1`: FLAC-style baseline. Frames of 4096 samples; per frame the cheapest of L/R, L/S, R/S, M/S; fixed polynomial predictor order 0-4 per channel; partitioned Rice coding. Integer only. Speed on Loser: compress 1.5 s, decompress 0.34 s (~115x faster than real time).
- **v2 (2026-12-15)**, format `MAU2` (v1 files no longer decode): LPC predictor, order 1-32, chosen per channel per frame by trying every order. Coefficients from a Tukey(0.5)-windowed autocorrelation (Levinson-Durbin), quantized to 15 bits and stored in the frame; prediction is integer only. Prediction continues across frames using the previous frame's last 32 samples (no warm-up samples). A Rice parameter of 31 marks an all-zero partition (silence, identical channels). **Beats FLAC -8 on every file: -0.6% on Loser.** Speed on Loser: compress 18 s (12x real time), decompress 0.75 s (~300x real time).

  Tried on vibe_ace and not kept: 12-bit coefficients (-0.2%), trying both 12 and 15 bits (-0.2%, 2x slower), three windows (-0.2%, 3x slower). Orders only up to 12 (like FLAC -8): +1.7%. Try settings with `cargo run --release --example tune -- file.wav`.
- **v3 (2026-12-15)**, format `MAU3` (older files no longer decode): Rice coding replaced by a context-mixing model and a binary arithmetic coder (integer only). Each residual is split into a size bucket (6 binary decisions down a tree) and the bits below its top bit. The bucket bits are predicted by 5 context models: fast residual energy, slow residual energy, both together, the previous two buckets, and the other channel's bucket at the same moment. A mixer (one weight set per tree node) and an APM combine them. **Loser: -0.55% vs v2, -1.1% vs FLAC -8.** Speed on Loser: compress 25 s, decompress 7.6 s (~29x real time).

  Why the gain is small: Loser still needs ~11 bits per sample after prediction, and most of those are noise that no coder can predict. The coder can only fix how well the size of each residual is guessed, and Rice already did that fairly well. Larger gains have to come from better prediction (step 5).

  Tried on a 60 s clip of Loser and not kept: half-bit energy steps (+0.03%), counter limits 60/127 (no change), faster or slower energy averages (no gain). Kept: mixer learning rate 1 instead of 6, and weight sets per tree node (-0.2% together).
- **v4 (2026-12-15)**, format `MAU4` (older files no longer decode): adaptive prediction after the LPC (`src/lms.rs`). Per channel, sample by sample: a 512-tap sign-error LMS filter on the LPC residual, then a 16-tap one, then (second stereo channel only) a 16-tap filter fed by the first channel's residual at the same moment. A stage-3 mixer learns how much to trust each of the three predictions. LPC orders limited to 1-8: with the filters in place, high LPC orders no longer pay for their coefficients. **Loser: -2.0% vs v3, -3.1% vs FLAC -8.** Speed on Loser: compress 17 s, decompress 11.7 s (~19x real time).

  Measured on the 60 s clip (v3: 7,403,765 bytes): first filter steps were 8x too large (+0.25%, worse than none). 256 taps at the right step -0.92%; 512 taps -0.95%; 1024 taps -0.83%; plus the 16-tap filter -1.15%; plus the cross-channel filter -1.23%; plus the stage-3 mixer -1.58%; plus LPC orders 1-8 -1.96%. A single fixed stereo mode was worse than choosing per frame.

  **Repetition ("code the predictable parts as a function") was measured and not built.** `tools/repetition_probe.py` looks for each block's best match in the previous 10 s. Loser does repeat every 8.66 s (4 bars), but vocals, effects and mixing make each pass different: the typical correlation is 0.12 (about chance), only 3% of blocks exceed 0.3, and the ideal net gain is ~0.05% of the file. It would pay off on music with exact digital loops.
- **v5 (2026-12-15)**, format `MAU5` (older files no longer decode): filter cascade 512 + 16 + 4 + 2 taps (was 512 + 16). Frame size, LPC limits and the filter layout can now be set in `Settings` for experiments (`examples/tune.rs`). **Loser: -0.30% vs v4, -3.4% vs FLAC -8.** Speed on Loser: compress 14 s, decompress 11.4 s.

  Measured on the 60 s clip (v4: 7,258,673 bytes) and **not kept**, because each was worse or within ±0.05%:

  | Idea | Clip size | vs kept v5 (7,237,465) |
  |---|---|---|
  | 2048-tap filter in front | 7,281,558 (v4 base) | worse: learns too slowly |
  | Learning steps proportional to input size | 7,233,806 | -0.05%, not worth a change |
  | Coder: other channel's energy + very fast energy as contexts | 7,238,211 | +0.01% |
  | Frames of 1024 / 2048 / 8192 samples | 7,270,741 / 7,247,604 / 7,238,733 | worse |
  | Cross-channel filter fed by LPC residual / signal | 7,238,179 / 7,244,775 | worse |
  | Separate filter state per signal type (L, R, M, S) | 7,243,608 | worse |
  | Keep stereo mode unless clearly better (hysteresis) | 7,237,126 - 7,240,477 | no gain |
  | Bias correction by sign of last residuals | 7,252,055 | worse |
  | Stage-3 weights chosen by residual size | 7,238,460 | worse |

  Where the bits go now (clip): size bucket 2.60 bits/sample, the 2 bits below the top 1.94, lower bits 5.38, sign 0.99. The lower bits and the sign cost what random bits cost: that is the noise floor of this recording. **On Loser, MATTU is close to what this design can reach.**

## Rules

- **Lossless or nothing:** every change has to pass a byte-for-byte round-trip test.
- **Measure everything:** every idea gets a size number on the same test files before it is kept.
- **Integer math only** in the codec, so results are the same on every machine.
