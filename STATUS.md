# Status (2026-12-15)

Read this first when resuming. Measured numbers are in the README.

## Current best

**v3 (`MAU3`)**: 26,936,744 bytes on Loser (68.45% of the WAV). FLAC -8: 27,247,707 (69.2%). **1.1% smaller than FLAC.** Round trip is byte-identical on all test files.

Compress 25 s, decompress 7.6 s on Loser (3:43 of audio).

Where the bits go: Loser needs ~11 bits per sample after prediction. The context-mixing coder (step 4) only gained 0.55% over Rice, so **prediction is now the bottleneck**.

## Test files (git-ignored)

- `data/loser.wav`: Loser (Tame Impala), from the user's CD-quality FLAC. Make it with
  `ffmpeg -i "01 Loser (Tame Impala).flac" -map 0:a -c:a pcm_s16le data/loser.wav`
- `data/loser60.wav`: seconds 60-120 of it, for quick tuning (~7 s per run):
  `ffmpeg -ss 60 -t 60 -i data/loser.wav -c:a pcm_s16le data/loser60.wav`. v3: 7,403,765 bytes.
- Quick-check tracks: Creative Commons Ogg files from `https://raw.githubusercontent.com/librosa/data/main/audio/`
  (`Kevin_MacLeod_-_Vibe_Ace.ogg`, `admiralbob77_-_Choice_-_Drum-bass.ogg`, `sorohanro_-_solo-trumpet-06.ogg`,
  `Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).ogg`), converted with ffmpeg to 44.1 kHz 16-bit.
  They are 22 kHz mono originals, so they are much easier than Loser. Loser is the number that counts.

## Next, in order

1. **Adaptive prediction (step 5):** after the LPC, run cascaded sign-LMS / NLMS filters (e.g. 256, 32, 16 taps) on the residual, sample by sample, in both encoder and decoder. Add inter-channel prediction (predict the second channel from the first channel's current sample). Then a "stage 2" mixer of predictors. This is how Monkey's Audio and OptimFROG beat FLAC by several percent.
2. Coder ideas left: model the bits below the top bit with energy context too; a second mixer chosen by energy.
3. Encoder speed: skip LPC orders that cannot win.
4. Player.
