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

## Use (planned)

```
cargo build --release
mattu-audio c input.wav output.mau     # compress
mattu-audio d output.mau restored.wav  # decompress
mattu-audio info input.wav             # show the WAV format
mattu-audio play output.mau            # decode and play (later)
```

Only `info` works right now.

## Rules

- **Lossless or nothing:** every change has to pass a byte-for-byte round-trip test.
- **Measure everything:** every idea gets a size number on the same test files before it is kept.
- **Integer math only** in the codec, so results are the same on every machine.
