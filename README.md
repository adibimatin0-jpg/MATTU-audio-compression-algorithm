# MATTU Audio Compression Algorithm

A **lossless** audio codec written in Rust (`.mau`), plus a lossy one (`.mal`) in progress. A `.mau` file decodes to exactly the same samples as the original WAV, bit for bit: nothing is lost. A `.mal` file is smaller and keeps only what the ear should notice.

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

Two ways to listen to a `.mau` file (the browser player also plays lossy `.mal`). Both start playing at once and decode while they play; neither writes a WAV to disk.

**Browser:** open [`player/mattu-player.html`](player/mattu-player.html) (one self-contained file, works offline and from `file://`) and drop a `.mau` or `.mal` file on it. The decoder is this crate compiled to WebAssembly and runs in a Web Worker, about 13x faster than real time, so a song is fully decoded in a few seconds while it already plays. The page shows:

- the waveform, painted as decoding moves along; click or drag to seek (seeking past the decoded part waits for the decoder);
- a strip with the bitrate of every coded frame (how hard each part of the song was to compress);
- size against the WAV, average bitrate, decoding speed;
- the CRC-32 check at the end: **Bit-exact** means the decoded audio and WAV header are identical to the original file. A `.mal` file shows **Lossy** instead (it has no CRC: it is not meant to be identical). `.mal` decodes about 110x faster than real time.

Keys: Space play/pause, left/right arrows 5 s. Rebuild after codec changes with `sh player/build.sh` (needs `rustup target add wasm32-unknown-unknown`). `player/player.html` is the source; the build inlines `mattu_audio.wasm` into `mattu-player.html`. `sh player/build.sh demo.mau out.html` also inlines a demo track (make one with `tools/make_demo.py`); a `demo.mau` served next to the page works too.

**Command line:** `mattu-audio play song.mau` streams the decoded WAV into `ffplay`, `aplay` or `paplay`, whichever is installed (on macOS it decodes to a temporary file for `afplay`). Set `MATTU_PLAYER` to use another program that reads a WAV on stdin, e.g. `MATTU_PLAYER="mpv -"`. The CRC is checked when decoding ends.

Both use `codec::StreamDecoder`, which decodes one 4096-sample frame at a time and computes the CRC as it goes; `decompress` is built on it too. The format has no seek points yet, so the decoder always starts at the beginning: seeking is instant inside the decoded part.

## Lossy format (`.mal`), work in progress

A second, **lossy** format next to the lossless `.mau`: it throws away sound the ear should not notice, to compete with MP3. Same repo, same context-mixing coder.

```
mattu-audio lc input.wav output.mal [kbps]   # lossy compress (default 128 kbps)
mattu-audio ld input.mal output.wav          # decode
```

How it works (`src/lossy/`):
1. **MDCT** of 2048-sample blocks (1024 new samples each), sine window. When a sudden sound is detected the block switches to **8 short 256-sample transforms**, with start/stop windows around them (as in AAC), so noise does not smear in front of drum hits.
2. **Psychoacoustic model** (`psy.rs`): masking spread over the Bark scale, tonality from spectral flatness, threshold of hearing. For long blocks the allowed noise is also capped by the quietest of 8 short sub-windows, with forward masking (the ear stays less sensitive just after a loud sound). A 10 dB safety margin below 500 Hz (fading out by 3 kHz) protects the bass.
3. **Stereo** per band: L/R or M/S, whichever needs fewer bits.
4. **Quantization** per band with the coarsest step whose noise stays under the allowed noise.
5. **Noise filling** (format version 3, "MAL3"): a band from 6 kHz up that quantizes to zero sends its loudness (2-3 bits), and the decoder fills it with noise at that loudness instead of leaving a hole. Bands above the lowpass, up to 20 kHz, are sent the same way, so the treble keeps its sizzle. M/S is chosen for such bands when the channels are alike, so the noise keeps the stereo image. The noise is a fixed pseudo-random sequence: a file always decodes to the same samples. MAL2 files still decode.
6. **High-band replication** (version 4, "MAL4"): above a split frequency (7.5 kHz at 64 kbps, 9 at 80, 10 at 96, 11.5 at 128, 15 at 192; stored in the header) nothing is coded but each band's loudness per channel. The decoder rebuilds those bands by copying its own decoded spectrum from just below the split (patches a quarter of the split wide) and scaling each band to the sent loudness, as HE-AAC's spectral band replication does. The copy keeps the timing of drum hits and the spacing of harmonics, which noise cannot. The bits saved go to the bass and mids. A per-band "noise instead of copy" flag exists in the format, but the encoder never uses it, because it measured worse.
7. **Context-mixing coder** for window types, flags, scale factors and values (MP3 uses fixed Huffman tables). Version 5 ("MAL5") strengthens the model. Magnitudes get two more contexts: the last block's values rescaled to the current step, and a finer view of the neighbours. The mixer learns more slowly, with weights picked by the previous value. Scale factors are mixed from three models that know how the last block's steps moved. Signs are predicted from the other channel's sign at the same frequency, which was coded as a coin flip before. Together that's about 1% smaller on real music (3% on the synthetic clips) at identical sound. Decoding is about 30% slower, still about 90x real time in the browser. `cargo run --release --example bits -- noise_db split_hz clips...` shows where the bits go: at 96 kbps, magnitudes 60%, signs 18%, scale factors 15%, noise and copy levels 4%.
8. **Rate control**: the encoder searches the overall noise level that hits the requested bitrate.

### How quality is measured

There is no listening panel here, and ViSQOL/PEAQ could not be installed, so there are two home-made meters. `tools/nmr_meter.py` is an independent **noise-to-mask ratio** meter, the principle behind PEAQ's NMR measures. It is built differently from the encoder's model (FFT instead of MDCT, Schroeder spreading, its own tonality rule), so it does not simply reward what the encoder optimizes. It runs at 2048-sample frames (like PEAQ) and at 256-sample frames (to catch pre-echo). "Bad frames" = frames where some band's noise exceeds the mask by more than 1.5 dB.

It ranks known codecs sensibly: MP3 improves steadily with bitrate, and Opus beats MP3, as listening tests do. But it is a model, not ears: **the claims below need a listening test to confirm.** Caveat: the encoder settings were tuned on seconds 60-120 of Loser using this meter; the first 60 s and the other tracks were not used for tuning.

### Results (Loser, full song, LAME for MP3)

| | Size | NMR long | bad long | NMR short | bad short |
|---|---|---|---|---|---|
| MP3 128 kbps | 3,570,425 | -12.15 | 8.1% | -10.63 | 19.9% |
| **MATTU 128 kbps** | **3,564,702** | **-14.11** | **4.3%** | **-12.38** | **10.9%** |
| **MATTU 112 kbps** | **3,120,388 (-13%)** | **-12.72** | **7.5%** | **-11.00** | **16.0%** |
| MATTU 104 kbps | 2,898,448 (-19%) | -12.01 | 9.8% | -10.30 | 19.5% |

Lower NMR and fewer bad frames are better. By this meter, MATTU reaches MP3 128's quality at about 104-112 kbps, i.e. **13-19% smaller**. Opus (a 2012 codec) is still better than MATTU at 96-128 kbps on Loser (first 60 s, unseen in tuning: Opus 128 -14.89 / 4.1% / -13.19 / 7.8%, MATTU 128 -14.14 / 4.8% / -12.34 / 11.8%) and about even at 192.

Compare yourself: `sh tools/lossy_eval.sh clip.wav` (MP3, Opus and MATTU at 96/128/192 kbps, both meters).

### Second meter and test set (phase 0 of [the plan](docs/LOSSY_PLAN.md))

The NMR meter counts every sample-level difference as noise, so it punishes noise filling even where it sounds right. `tools/sim_meter.py` compares what the ear gets instead: a ViSQOL-style similarity (NSIM, 1.0 = identical) of loudness over time in 32 auditory bands, ignoring what is below the threshold of hearing. It is not calibrated to ViSQOL's MOS scale (ViSQOL itself could not be installed here). It ranks codecs sensibly: MP3 64 < MP3 128 < MP3 192, Opus 64 < 96 < 128, and a 10 kHz lowpass scores badly.

- `tools/make_testset.py data/testset`: 8 synthetic 10 s clips of the classic hard cases (castanets, glockenspiel, harpsichord, applause, wide pad, bass groove, sung vowels, piano). Made from scratch, no licence needed.
- `tools/eval_set.py data/testset --match`: both meters on every clip; `--match` gives MATTU, per clip, the bitrate Opus really used (Opus overshoots its target by up to 50% on hard clips), so they are compared at the same file size. Real music and synthetic clips are summarized separately: the synthetic ones are sparse and easy for an adaptive coder, so they must not decide.
- `tools/abx_kit.py`: a blind A/B listening kit (original, A, B, answer file) from any two decoded files.

Results at the same file size as Opus, real music (three 20 s stretches of Loser, 20 s of Brahms), NSIM (higher is better):

| Opus target | Opus | MAL2 | MAL3 | **MAL4** |
|---|---|---|---|---|
| 64 kbps | 0.9899 | 0.9804 | 0.9847 | **0.9898** (tie) |
| 80 kbps | 0.9938 | 0.9888 | 0.9903 | **0.9925** |
| 96 kbps | 0.9957 | 0.9929 | 0.9936 | **0.9952** |
| 128 kbps | 0.9976 | 0.9967 | 0.9969 | **0.9976** (tie) |

**Encoder retune (phases 3-4, same MAL4 format):** a stricter bass margin (15 dB instead of 10), 3 dB more noise allowed above 8 kHz, and new masking offsets (tones 11 + Bark dB, noise 8 dB, instead of 14.5 + Bark and 5.5). These were tuned on the clips above, so they were checked on clips the tuning never saw (`data/valset`: Loser at 1:35 and 3:15, plus 20 s of two Creative Commons tracks from librosa):

| Opus target | Opus | MAL4 before retune | **MAL4 retuned** |
|---|---|---|---|
| 64 kbps | 0.9889 | 0.9900 | **0.9914** |
| 80 kbps | 0.9929 | 0.9929 | **0.9942** |
| 96 kbps | 0.9950 | 0.9949 | **0.9958** |
| 128 kbps | 0.9974 | 0.9975 | **0.9980** |

On the two unseen Loser clips alone (the hard, real CD material) it is a tie with Opus, not a win: ahead at 64 kbps, level at 80, within ±0.0005 either way at 96-128. The two library tracks (22 kHz mono sources, easy) put it ahead on average. Tried in phases 3-4 and not kept: intensity stereo (it triggered in 13% of M/S bands, but almost only where the side channel was inaudible anyway, so there was no measurable gain); rate-distortion quantization, i.e. dropping ±1 values while a band's noise stays under its threshold (worse at every strength: it takes bits from where the rate control wants them); quantizer rounding 0.30-0.50 (0.38 stays); M/S bias; forward masking 0.6-0.9.

**Real recordings, never used for tuning (`data/realset`, made by `tools/fetch_realset.py`).** Four 20 s clips of freely licensed, full-band 44.1 kHz recordings: two passages of Debussy's *Feux d'artifice* (one quiet, one loud) and a Chopin étude played on a concert grand (MAESTRO, CC BY-NC-SA 4.0), and a New Orleans funk drum kit take (Groove, CC BY 4.0). The script reads only these tracks out of the public dataset zips with HTTP range requests, and the audio stays out of the repository. MAL5 against Opus at the same file size, NSIM:

| Opus target | Opus | **MAL5** | MATTU weakest region (4-10 kHz) vs Opus |
|---|---|---|---|
| 64 kbps | **0.9896** | 0.9882 | 0.966 vs 0.981 |
| 80 kbps | **0.9942** | 0.9936 | 0.982 vs 0.990 |
| 96 kbps | 0.9959 | **0.9962** | 0.990 vs 0.993 |
| 128 kbps | 0.9975 | **0.9982** | 0.996 vs 0.995 |

So on new material MATTU wins at 96-128 kbps and loses at 64-80. The loss sits almost entirely in one clip, the quiet Debussy passage (0.9821 against 0.9901 at 64 kbps), and in the 4-10 kHz region: MATTU is better than Opus in the bass and mids, worse just below the replication split. It is not the replicated treble: turning replication off, or moving the split to 10 kHz, changes nothing there. Moving the bass/treble margins (tilt 10/0 instead of 15/3) shifts the scores by at most 0.0005, so I did not retune on four clips. What is missing is likely Opus's energy-exact bands: quiet piano partials at 4-8 kHz get zeroed or noise-filled in MATTU, where Opus keeps each band's energy exact. Full pop/rock mixes with vocals are still missing from this set, because the free datasets that have them (MUSDB18, MedleyDB) are on Zenodo, which refuses downloads from this cloud machine.

**Podcasts and speech: speech mode (`data/podset`, made by `tools/fetch_podset.py`).** Three 30 s mono clips, loudness-normalized to -16 LUFS like a published podcast: two speakers talking freely (EARS studio speech, CC BY-NC 4.0) and one voice over a drum groove 20 dB down, like a music bed.

Bit accounting showed what was wrong at low rates: at 16 kbps, **42% of the file was the treble envelope** (the levels of the noise-filled and replicated bands up to 20 kHz, every block), and another 20% scale factors. Short blocks made it worse: 18% of speech blocks switched to 8 short windows, each with its own levels. Below 64 kbps the encoder now switches to a speech mode, chosen by bitrate:

- the coded band ends lower (3 kHz at 16 kbps, 4.5 kHz at 24 and 32, 6.25 kHz at 48); below 40 kbps everything above it is noise, not copies;
- fill levels are sent in coarser steps (6 dB at 16 kbps, 4.5 dB at 24, 3 dB at 32, unchanged from 48);
- short blocks need a 3x stronger attack (20 instead of 6 below 28 kbps, 12 up to 56);
- format version 6 predicts each fill level from the band below in the same block plus how the two bands differed in the last block (speech gets louder and quieter by syllable, but its spectral shape moves slowly). That saves 11-16% of the envelope bits.

Only the predictor is a format change: version 5 files still decode identically, and the player plays version 6. Music at 64 kbps and above sounds the same (NSIM unchanged to ±0.0003 on both music sets) and is a little smaller. At the same file size, NSIM:

| Target (mono) | Opus | MP3 (LAME) | MATTU before | **MATTU speech mode (v7)** | 1 hour of podcast |
|---|---|---|---|---|---|
| 16 kbps | **0.9356** | 0.7752 (32 kbps, its minimum) | 0.8290 | 0.9195 | 7 MB |
| 24 kbps | **0.9591** | 0.7898 (32 kbps) | 0.9262 | 0.9476 | 11 MB |
| 32 kbps | **0.9671** | 0.8236 | 0.9593 | 0.9615 | 14 MB |
| 48 kbps | 0.9768 | 0.9469 | 0.9795 | **0.9782** | 22 MB |
| 64 kbps | **0.9929** | 0.9884 | 0.9915 | 0.9915 | 29 MB |

**Fix for buzzy "f", "s", "sh" and "ch" (format version 7).** Listening showed what NSIM missed: hiss sounds came out noisy and buzzy at 16 and 24 kbps, worse than Opus. At a low split the copy patches are narrow (500 Hz at 16 kbps), so one small slice of spectrum was repeated about 20 times up to 12 kHz. That puts a comb pattern into what should be smooth noise. During an "f" the slice holds only a few stray coded values, which were then scaled up by as much as 60 dB. `tools/fric_meter.py` now measures this: in the original's hiss frames, the repeated structure across 2.5-11 kHz compared with the original ("comb", 0 = none). It agrees with the listening test: Opus 0.00, MP3 64 kbps 0.03, MATTU 0.13 at 16 kbps and 0.40 at 24. Version 7 adds two header bytes that steer the decoder's treble rebuild, at no cost in bits:

- **hiss detection:** a block whose sent treble outweighs, per bin, the decoded octave below the split by more than -6 dB is a hiss, and its whole treble is rebuilt as noise;
- **copy limit:** in other blocks, copy only up to twice the split, noise above.

Averaged over the three podcast clips, comb went from +0.125 to -0.010 at 16 kbps, from +0.403 to +0.009 at 24 and from +0.331 to +0.036 at 32 (Opus: -0.003 to -0.004). NSIM drops slightly (16 kbps 0.9326 → 0.9296, 24 kbps 0.9535 → 0.9509), because NSIM only compares loudness and cannot hear the buzz. Tried first: the per-band noise flag from version 4, decided by the encoder. It removes the buzz too, but the flags flip so often that they cost 1.3 kbps, 8% of a 16 kbps file. Pure noise above the split removes the buzz but loses the voice's harmonics at 2-4 kHz. Music (64 kbps and up) keeps both rules off and decodes exactly as before. **Confirmed by ear (2026-12-17):** in a second listening test the "f" and "ch" sounds at 16 and 24 kbps were clean.

**Fix for a vibration on voices (encoder only, still version 7).** The next listening test heard a small vibration on the voices. The cause was the copied treble on vowels. Copied MDCT harmonics, shifted by a fixed 500 Hz, do not sit on the voice's own harmonics, and they wobble from block to block. `tools/rough_meter.py` now measures this ("harm": how well the decoded harmonic pattern at 1.5-5 kHz matches the original, 0..1). Averaged over the three podcast clips, before → after (Opus):

| | 16 kbps | 24 kbps | 32 kbps |
|---|---|---|---|
| harm | 0.105 → **0.232** (0.402) | 0.374 → **0.453** (0.536) | 0.649 → **0.651** (0.629) |

Below 2 kHz MATTU's harmonics match the original better than Opus's (0.89 against 0.73 at 0.5-1 kHz). The loss was all in the copied range (0.07 at 2-3 kHz). Below 40 kbps nothing is copied any more: the voice is coded up to a higher split (3 kHz at 16 kbps, 4.5 kHz at 24 and 32), with noise above. The format already allowed this (copy limit = split), so files still decode with the same player. NSIM drops by up to 0.01 (16 kbps 0.9296 → 0.9195, 24 kbps 0.9509 → 0.9476, 32 kbps 0.9635 → 0.9615), because it cannot hear the wobble. Tried first: sending a pitch-aligned copy shift per block (a format change). It moved harm only from 0.11 to 0.14, because copied MDCT values keep the wrong phase from block to block whatever the shift. Dropped. **Confirmed by ear (2026-12-17):** the vibration is gone at 16 and 24 kbps.

**Pitch tools (format version 8; harmonic fill on below 40 kbps).** To get the voice's harmonics above the coded band, as Opus does at 16 kbps, two pitch tools were built. Both send the voice's pitch period and a gain per block (about 1% of a 16 kbps file):

1. **Pitch pre/post-filter** (`src/lossy/pitch.rs`, as in Opus's CELT layer). Before the transform the encoder applies the comb filter `x[n] - g(0.46 x[n-T] + 0.27(x[n-T-1] + x[n-T+1]))`, and the decoder applies the exact inverse, a feedback comb. This rebuilds the harmonics and moves the coding noise onto them. A unit test checks the inverse to 1e-6 across changes of period and gain.
2. **Harmonic fill noise:** the decoder shapes the noise of uncoded bands with the same comb, so the noise has the voice's harmonic pattern. Coded bands are untouched.

The pitch search runs on a pre-emphasized signal (without that, it locked onto a 1 ms lag: a voice is mostly low frequencies, and a smooth signal correlates with itself at any short lag), with periods of 80-1000 samples (shorter ones found the first formant's ringing). Results at 16 kbps on the three podcast clips:

| | NSIM | harm |
|---|---|---|
| speech mode (default) | 0.9194 | 0.232 |
| + noise in the 2.6-3 kHz hole under the coded band | **0.9259** | 0.204 |
| + hole fill + pitch post-filter (strong) | 0.9016 | ~0.19 |
| + hole fill + pitch post-filter (gentle) | 0.9241 | ~0.21 |
| + hole fill + harmonic fill noise | 0.9245 | 0.211 |
| Opus | 0.9356 | 0.402 |

Neither tool helps by these meters. The post-filter's feedback amplifies coding noise on the harmonics by up to 1/(1-g) (10 dB at the gains a voice gets), which outweighs the harmonics it rebuilds. Four pitch values per block (one every 5.8 ms, to follow pitch glides) were worse: they cost 4.6% of the bits. The harmonic fill gives the 3-4 kHz noise only a little structure (harm 0.05 → 0.08). Both tools stay in the format, and the decoder and player play them, so listening tests can decide. Enable them with `MAL_TUNE=pf=1,pf_mode=1` (post-filter) or `pf=1,pf_mode=2` (harmonic fill), and the hole fill with `nf_hz=2000`.

**Picked by ear (2026-12-17).** A blind listening test of five versions at 16 kbps (current, hole fill, hole fill + post-filter, hole fill + harmonic fill, Opus 16) chose hole fill + harmonic fill as the best. It is now the default below 40 kbps (header byte 25 = 2, fill noise from 2 kHz). By the meters it is level with the version before: NSIM 16 kbps 0.9194 → 0.9245, 24 kbps 0.9476 → 0.9475, 32 kbps 0.9615 → 0.9609. Music at 64 kbps and up decodes exactly as before. Turn it off with `MAL_TUNE=pf=0,nf_hz=6000`.

At 16 kbps MATTU matches Opus in the bass and mids (0.937 against 0.936 for 0.5-4 kHz) and trails it in the treble. The uncompressed source is 318 MB an hour (44.1 kHz mono 16-bit), so 32 kbps is 22x smaller and 16 kbps is 45x smaller. Tried and not kept: a hard bandwidth cap at 8-11 kHz (better voice band, but the lost treble scores much worse), holding fill levels steady over time (worse treble), rebuilding speech treble with noise instead of copies (worse). Going further needs a real speech tool: a long-term pitch predictor, or linear prediction of the spectral envelope instead of per-band scale factors (now the largest side cost). **Caveat:** fewer short blocks can let pre-echo through on plosives, which NSIM only partly hears: listen before trusting the 16-24 kbps numbers.

On the synthetic clips MAL4 beats Opus at every rate (0.9953 against 0.9862 at Opus 64). MAL4 at 64 kbps scores like MAL3 at about 80, so the same quality for roughly 20% fewer bits. The NMR meter scores MAL4 much worse (about -5 to -9 at 64-96 kbps). That is expected: rebuilt treble is not the original waveform, and NMR counts any difference as noise. **Caveat:** NSIM only compares loudness in 32 bands over time. It cannot hear whether copied treble has the right timbre inside a band (replication can sound metallic), so listening tests decide.

MAL3 notes:

Noise filling gives MAL3 MAL2's quality for about 11% fewer bits at 64 kbps and 6-7% at 80-96 (by NSIM). The two meters disagree about Opus: by NMR MATTU is ahead, by NSIM Opus is ahead, by roughly one bitrate step (MAL3 at 96 is about Opus at 80). On the synthetic clips MATTU leads by both meters. Tried in phase 1 and not kept: noise inside coded bands (worse by NSIM at every level and start frequency tried), noise in bands below 6 kHz (hurts the bass and mids: narrow tonal bands do not sound like noise), and replacing noise-like bands with noise outright (PNS: worse).

What made the difference (128 kbps, tuning clip, NMR long / bad long / NMR short / bad short; MP3: -12.01 / 8.8% / -10.63 / 19.7%):

| Step | Result |
|---|---|
| First version (long blocks only) | -12.33 / 6.2% / -9.67 / 33.1% |
| + block switching | -12.34 / 4.2% / -9.81 / 33.1% (few blocks switch on this loud master) |
| + short-time cap with forward masking 0.8 | -12.91 / 4.3% / -10.67 / 25.2% |
| + 10 dB bass margin | **-13.81 / 5.0% / -12.14 / 11.6%** |

The last step came from a per-frequency breakdown: MP3 keeps its bass noise ~28 dB under the mask and takes its risks in the treble; MATTU had spread noise evenly, so its bass noise showed in short frames. Tried and not kept: half-length blocks (1024-sample window: worse), more sensitive attack detection (worse), a 14 dB bass margin (no better), relaxing the treble by 3 dB (mixed).

## Results (lossless `.mau`)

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
