# Status (2026-12-15)

Read this first when resuming. Measured numbers are in the README.

## Current best

**v2 (`MAU2`)**: 27,085,942 bytes on Loser (68.8% of the WAV). FLAC -8: 27,247,707 (69.2%). **We beat FLAC by 0.6%** on Loser and by more on the sample tracks. Round trip is byte-identical on all test files.

Compress 18 s, decompress 0.75 s on Loser (3:43 of audio).

## Test files (git-ignored)

- `data/loser.wav`: Loser (Tame Impala), from the user's CD-quality FLAC. Make it with
  `ffmpeg -i "01 Loser (Tame Impala).flac" -map 0:a -c:a pcm_s16le data/loser.wav`
- Quick-check tracks: Creative Commons Ogg files from `https://raw.githubusercontent.com/librosa/data/main/audio/`
  (`Kevin_MacLeod_-_Vibe_Ace.ogg`, `admiralbob77_-_Choice_-_Drum-bass.ogg`, `sorohanro_-_solo-trumpet-06.ogg`,
  `Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).ogg`), converted with ffmpeg to 44.1 kHz 16-bit.
  They are 22 kHz mono originals, so they are much easier than Loser. Loser is the number that counts.

## Next, in order

1. **Context-mixing coder (step 4):** replace Rice with the MATTU mixer + arithmetic coder, with contexts such as recent residual energy. Expected to be the biggest single gain.
2. **Cascaded LMS filters + mixing (step 5):** adaptive prediction, like Monkey's Audio / OptimFROG.
3. Encoder speed: 18 s per song is fine for now; skip LPC orders that cannot win if it gets in the way.
4. Player.
