# Plan: a smaller, better MATTU lossy (`.mal`) that beats Opus

Written 2026-12-16. Starting point: MAL2, the first lossy version.

## Where we stand

Loser (Tame Impala), full song, measured with `tools/nmr_meter.py`. NMR is the noise level against the masking level, in dB; lower is better. "Bad" is the share of frames where at least one band is above the mask.

| kbps | Opus size | Opus NMR | Opus bad | MATTU size | MATTU NMR | MATTU bad |
|---:|---:|---:|---:|---:|---:|---:|
| 64 | 1,846,983 | -8.90 | 38.7% | 1,784,363 | -8.37 | 25.8% |
| 80 | 2,306,517 | -10.64 | 18.6% | 2,230,151 | -9.84 | 18.2% |
| 96 | 2,772,165 | -12.21 | 12.7% | 2,675,194 | -11.29 | 13.4% |
| 104 | 3,004,856 | -12.93 | 11.9% | 2,898,448 | -12.01 | 9.8% |

So MATTU at 104 kbps is about 3.5% smaller than Opus 104 and has fewer bad frames. Its average noise, though, is 0.9 dB worse. Overall the two are roughly even, with Opus a little ahead on average quality. **Beating Opus** here means MATTU at a given bitrate matching or beating Opus at a higher one, by every meter we trust and by ear. The goals:

- **Goal 1:** MATTU 80 kbps at least as good as Opus 96 (17% smaller).
- **Goal 2:** MATTU 96 kbps at least as good as Opus 128.

## Why Opus is good, and where we can do better

Opus (its music layer, CELT) does three things MATTU does not do yet:

1. **It never leaves holes.** It sends each band's energy exactly, and when there are no bits for the detail, it fills the band with folded spectrum or noise at the right loudness. MATTU sets a band to zero when it can't afford it. The ear hears those gaps as "underwater" or "swirly" sound, and that matters most at 64-104 kbps.
2. **A pitch filter** (pre- and post-filter) for harmonic sounds such as voice and sustained notes.
3. **Ten years of tuning by ear.**

There are also things MATTU does that Opus cannot:

- **A stronger entropy coder.** MATTU's context-mixing coder adapts to each song. Opus uses fixed probability tables, because it must work packet by packet over a network with no memory between packets. Expected gain: 5-10% of the bits.
- **Longer windows.** Opus is limited to 20 ms frames because it is built for calls. MATTU uses 2048-sample (46 ms) windows, which code tonal music more efficiently.
- **No latency limit, so look-ahead encoding.** The encoder can see the whole song: two passes and a smarter way to spread bits across the song.

## The plan, in order of expected gain per week of work

### Phase 0: a measuring stick we can trust (first, and required)

Our NMR meter counts any difference from the original as noise. Phases 1 and 2 add deliberate noise that sounds right but differs sample by sample, and the NMR meter will score that as worse even when it sounds better. Without a better meter we would tune in the wrong direction.

- Build **ViSQOL v3** (Google, open source, audio mode) as the main objective score, and keep NMR to watch for pre-echo.
- Make a **test set of 8-10 clips**, 20 s each: voice, piano, strings, rock, electronic, applause and castanets (the classic hard cases). Use free-licence music only, so the set can live in the repo.
- Write `tools/abx_kit.sh`, which makes blind A/B kits like the Loser one in a single command, for checking by ear. Your ears decide each phase.

### Phase 1: noise filling and band energy (biggest gain at 64-104 kbps)

- For every band that quantizes to zero, send its energy (a coarse 1.5 dB step, context-coded, about 2-3 bits) and let the decoder fill it with noise at that energy.
- Inside coded bands, fill the zeroed bins at the band's leftover energy.
- Retune the encoder: it can now drop more bands, because a dropped band no longer leaves a hole.
- **Expected:** same quality at **10-15% fewer bits** at 96-104 kbps, more at 64.

### Phase 2: high-band replication, a form of bandwidth extension (big gain at 64-96 kbps)

- Above a split frequency of about 9-11 kHz, don't code the fine detail. Send only a coarse energy envelope (and tonality flags), and let the decoder rebuild the band by copying the spectrum from below, shaped to that envelope.
- The cutoff can then go up to 20 kHz without spending bits on it, which removes the dull sound of the current lowpass.
- **Expected:** a further **15-20%** at 64-96 kbps. This is how HE-AAC beats plain AAC at low bitrates.

### Phase 3: stereo

- Intensity stereo above about 6 kHz: send one channel, plus a left/right balance per band.
- Better M/S decisions: use the real bit cost from the coder, not the perceptual-entropy estimate.
- **Expected: 5-8%** on wide stereo mixes.

### Phase 4: smarter encoder (rate-distortion)

- **Trellis quantization:** for each coefficient, also try rounding it down, and keep whichever gives the lowest bits plus weighted noise. Our coder can report the exact bit cost.
- **Two-pass VBR:** spend bits where the ear notices, with a cap on the bitrate of any 10-second stretch.
- **TNS (temporal noise shaping):** controls pre-echo without switching to short windows, which cost bits.
- **Expected: 5-10%.**

### Phase 5: entropy coder contexts

- Add more contexts to the coefficient model: the same bin in the previous block, the other channel's same bin, and the band's tonality.
- Add a second mixer layer and an SSE stage, as the lossless coder has.
- **Expected: 3-6%.** Decoding stays far faster than real time (110x now).

### Phase 6: harmonic tools

- A pitch post-filter, like Opus's, or long-term prediction in the MDCT domain for sustained tones and voice.
- **Expected:** a few percent on average, more on voice and solo instruments.

## Will it beat Opus?

The phases combined give roughly **30-45% fewer bits at the same quality**, measured from today's MAL2. The estimates overlap, so the true total will be lower than their sum. Opus is only a little ahead of us today, so even the low end of that range clears Goal 1. Goal 2 is harder: at 128 kbps Opus is already close to transparent, and there is less left to win. My estimate:

- **Goal 1** (80 beats Opus 96): likely. Phases 0-2 alone should reach it.
- **Goal 2** (96 beats Opus 128): possible, but only after phases 3-5 and real tuning by ear.

Limits to keep in mind: each phase adds format features, so each one is a new format version (MAL3, MAL4, ...). The player must be rebuilt with each one, and old files stay playable only if we keep the old decoder. Encoding gets slower, especially with trellis quantization and two passes; that is fine for files, but not for live streaming.

## Progress

- **Phase 0, done (2026-12-16).** ViSQOL could not be installed here, so `tools/sim_meter.py` is a home-made ViSQOL-style meter (NSIM on auditory-band spectrograms). There's also a synthetic test set (`tools/make_testset.py`), a runner (`tools/eval_set.py --match`, which compares at Opus's real file size) and a listening-kit tool (`tools/abx_kit.py`). Lesson: Opus overshoots its target bitrate by 20-50% on hard clips, so the size has to be matched before comparing.
- **Phase 1, done (2026-12-16), format MAL3.** Noise filling for empty bands from 6 kHz up, and noise-only bands above the lowpass up to 20 kHz. On real music it saves 6-11% for the same NSIM, less than the 10-15% expected. Noise inside coded bands and PNS were tried and made things worse. By NSIM, MAL3 is still about one bitrate step behind Opus on real music (96 ≈ Opus 80); by NMR it is ahead. Goal 1 is not reached yet.
- The measurements point to what's left: above 4 kHz, MATTU's band levels wobble twice as much as Opus's over time. That favours energy-exact bands (Opus's approach: send each band's energy, then its shape) together with phase 2.

- **Phase 2, done (2026-12-16), format MAL4.** High-band replication above a split that depends on the bitrate (7.5 kHz at 64 kbps up to 15 kHz at 192). By NSIM on real music at Opus's file size it ties Opus at 64 and 128 kbps and is slightly behind at 80 and 96. It beats Opus on every synthetic clip. It saves about 20% against MAL3 for the same score, within the 15-20% expected. Goal 1 (80 kbps as good as Opus 96) is still not reached: MAL4 80 scores 0.9925 against Opus 96's 0.9957. Not confirmed by ear yet.

- **Phases 3 and 4, done (2026-12-16), encoder only.** Intensity stereo and rate-distortion quantization were built and measured. Neither helped, so both were removed; details in the README. Retuning the psychoacoustic settings against the NSIM meter (bass margin, treble allowance, masking offsets) did help, and the gain held on music the tuning never saw. MATTU now beats Opus at the same size at 64-128 kbps on unseen clips on average, and ties it on the hard real-CD material. That is a 5-10% gain, below the 5-8% (stereo) plus 5-10% (encoder) the plan expected. Goal 1 is still open: MATTU 80 kbps scores 0.9942 against Opus 96's 0.9950.

- **Phase 5, done (2026-12-16), format MAL5.** More contexts for magnitudes, scale factors and signs: 1.0% smaller on real music at identical sound, below the 3-6% expected. A bit-accounting tool (`examples/bits.rs`) shows the split: magnitudes 60%, signs 18%, scale factors 15%. The coder was already close to what these contexts can predict. Goal 1 is still open: MATTU 80 kbps scores 0.9943 against Opus 96's 0.9950 on unseen music.

- **Real test music added (2026-12-16).** `tools/fetch_realset.py` builds `data/realset`: concert piano (MAESTRO) and a drum kit (Groove), all full-band recordings the tuning never saw. At Opus's file size MAL5 wins at 96 and 128 kbps but loses at 64 (0.9882 vs 0.9896) and 80 (0.9936 vs 0.9942). The loss is at 4-10 kHz on a quiet piano passage, below the replication split. This is the best evidence yet for the energy-exact bands idea from phase 1: send each band's energy exactly, so that quiet tonal partials are never zeroed. That is the next format change to try (MAL6). Goal 1 is further away on this set: MATTU 80 scores 0.9936 against Opus 96's 0.9959.

- **Speech mode (2026-12-16), format version 6.** For podcasts below 64 kbps. Bit accounting at 16 kbps showed 42% of the file going to the treble envelope and 20% to scale factors. Fixes: a lower split, coarser fill levels, fewer short blocks, and a fill-level predictor built from the band below plus the last block's spectral shape. On podcast clips at Opus's file size: 16 kbps 0.8290 → 0.9326 (Opus 0.9356), 24 kbps 0.9262 → 0.9535 (Opus 0.9591), and a tie at 32 kbps. Music at 64 kbps and up is unchanged.

- **Buzzy fricatives fixed (2026-12-16), format version 7.** First listening test of speech mode: "f" and "ch" sounded noisy and buzzy. The cause was narrow copy patches repeated many times, which puts a comb pattern into hiss. A new meter (`tools/fric_meter.py`, "comb") measures it and agrees with the ear. The decoder now rebuilds hiss blocks, and anything above twice the split, as noise, with no extra bits. The buzz is down to Opus's level; NSIM, which cannot hear this, drops by 0.003. Lesson: NSIM is blind to texture inside a band, so every treble-rebuild change needs this meter or a listening test. Confirmed by ear on 2026-12-17: the fricatives are clean now.

- **Vibration on voices fixed (2026-12-17), encoder only.** Second listening test: a small vibration on the voices. The copied treble put harmonics off the voice's pitch, and copied MDCT values wobble from block to block (wrong phase), even with a pitch-aligned shift (tried and dropped). Below 40 kbps the voice is now coded up to 3-4.5 kHz with noise above, and nothing is copied. Harmonic match ("harm", `tools/rough_meter.py`) at 16 kbps went from 0.11 to 0.23 (Opus 0.40). To get closer to Opus at 16 kbps the coder itself needs to be better at harmonics: a pitch predictor (long-term prediction) for the coded band. Confirmed by ear on 2026-12-17: the vibration is gone.

- **Pitch predictor (2026-12-17), format version 8, off by default.** Two tools: a CELT-style pitch pre/post-filter, and harmonic shaping of the decoder's fill noise. Both are built, tested and played by the player, but neither measured better than without them. The post-filter amplifies coding noise on the harmonics, and the comb gives the fill noise only a little harmonic structure. A side finding: zeroed bands just under the coded band leave a hole at 2.6-3 kHz in voices, and filling it raises NSIM by 0.0065 at 16 kbps. A listening test (2026-12-17) picked hole fill plus harmonic fill noise as the best of five versions, so that is now the default below 40 kbps; the post-filter stays off. What would actually close the gap to Opus at 16 kbps is coding the harmonics themselves more cheaply, e.g. long-term prediction inside the transform (predict this block's MDCT from the decoded past at the pitch lag) or a time-domain speech core.

## The player

Done in this step: `player/mattu-player.html` plays `.mal` as well as `.mau`. It picks the format by the file's magic bytes. Every later phase rebuilds the player (`sh player/build.sh`) so it always plays the newest format.
