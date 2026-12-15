# Core algorithm

This file describes the design. Parts marked *(planned)* are not built yet.

## 0. Input

PCM WAV: 16-bit (later 24-bit), 1 or 2 channels, any sample rate. One second of CD audio (44.1 kHz, 16-bit stereo) is 176,400 bytes.

Header fields (rate, channels, bits) and any extra WAV chunks are stored as-is, so the restored file is **byte-identical**, not only sample-identical.

## 1. Framing

Samples are split into frames of 4096 samples per channel. Since v2, prediction carries across frames: each frame uses the last 32 samples of the previous one as history, so no warm-up samples are stored. A "reset point" every N frames will allow seeking later.

## 2. Stereo decorrelation

For each sample pair (L, R):

```
side = L - R
mid  = R + (side >> 1)        // equals floor((L+R)/2), exactly reversible
```

Inverse: `R = mid - (side >> 1)`, `L = side + R`. The encoder can choose per frame between L/R, M/S, L/S and R/S, picking the cheapest, like FLAC does. Later the second channel can also be predicted *from* the first (inter-channel prediction).

## 3. Prediction

The predictor guesses sample `x[n]` from the previous samples. Better guesses mean smaller residuals.

Stages, applied in series (each stage predicts the error left by the stage before it):

1. **Fixed polynomial** (order 0-4, FLAC style). Cheap baseline:
   `p = 2·x[n-1] - x[n-2]` and so on.
2. **LPC** of order up to 32, coefficients computed per frame (Levinson-Durbin) and stored quantized in the frame header. *(built in v2; used instead of stage 1 when cheaper, not in series yet)*
3. **Cascaded adaptive filters (sign-error LMS)** on the LPC residual: 512 taps, then 16, 4 and 2 taps (v5), then (second stereo channel) 16 taps fed by the first channel's residual at the same moment. They learn while decoding, so they cost no side information. *(built in v4, `src/lms.rs`)*
4. **Stage-3 mixing:** three weights, adapted by sign-sign LMS, combine the three filter predictions. *(built in v4)*
5. **Long-term (repetition) prediction:** predict a block as gain x an earlier block (a loop or a repeated bar). *(measured, not built: ~0.05% on Loser, see README)*

All filters use integer, fixed-point math with defined rounding, so encoder and decoder stay exactly in step.

## 4. Residual

```
e[n] = x[n] - prediction[n]
```

Map to unsigned (as built in v1) for coding: `u = (e << 1) ^ (e >> 31)` (zig-zag).

## 5. Entropy coding

**Baseline: Rice coding** (FLAC style, built in v1). The parameter `k` is picked per partition. Simple and fast, and it gives a reference number to beat.

**Main coder: context mixing + binary arithmetic coding** (from MATTU text, built in v3, see `src/model.rs`):

- Split each residual into *bucket* (roughly log2 of |e|, coded with a binary tree) + *low bits*.
- The bucket bits are predicted from contexts such as:
  - the recent average residual size (an energy estimate, the strongest context),
  - the previous residual's bucket,
  - the other channel's residual at the same time,
  - the position in the bucket tree.
- A logistic mixer combines these predictions, followed by an SSE/APM stage, and the arithmetic coder writes about -log2(p) bits.
- Low bits close to the noise floor are almost random: code them with a simple adaptive model or store them directly.

## 6. File format `.mau` (draft)

```
magic     "MAU1"
version   u8
wav hdr   length + original header bytes (for byte-identical restore)
info      sample rate, channels, bits per sample, total samples
frames    [frame header + coded residuals] ...
trailer   extra WAV chunks, CRC32 of the original file
```

The decoder checks the CRC32 and fails loudly if the output is not exact.

## 7. Player *(planned)*

Decoding at the speed of the MATTU text coder (~1 MB/s) is about 5× faster than CD playback needs (176 KB/s), so decoding while playing is realistic. Plan: `mattu-audio play` decodes frames into a ring buffer feeding the sound card. Until then: decode to WAV and use any player.

## 8. Build order

1. WAV reader/writer with byte-identical round trip. ✅
2. Fixed predictor + Rice coding → first real `.mau` and a first size number. ✅ v1: 71.6% on Loser (FLAC -8: 69.2%)
3. Stereo modes + LPC → should be near FLAC. ✅ v2: 68.8% on Loser, beats FLAC -8 (69.2%) on every test file
4. Replace Rice with the context-mixing arithmetic coder. ✅ v3: 68.45% on Loser (-1.1% vs FLAC -8)
5. Cascaded LMS filters + mixing → aim past FLAC, toward OptimFROG. ✅ v4: 67.1% on Loser (-3.1% vs FLAC -8)
6. Streaming player.
