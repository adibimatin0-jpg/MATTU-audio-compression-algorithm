# Status (2026-12-15)

Read this first when resuming. Measured numbers are in the README.

## Current best

**v1 (`MAU1`)**: 28,168,337 bytes on Loser (71.6% of the WAV). FLAC -8 gets 27,247,707 (69.2%), so we are 3.4% behind FLAC. Round trip is byte-identical on all test files.

## Test files (git-ignored)

- `data/loser.wav`: Loser (Tame Impala), from the user's CD-quality FLAC. Make it with
  `ffmpeg -i "01 Loser (Tame Impala).flac" -map 0:a -c:a pcm_s16le data/loser.wav`
- Quick-check tracks: Creative Commons Ogg files from `https://raw.githubusercontent.com/librosa/data/main/audio/`
  (`Kevin_MacLeod_-_Vibe_Ace.ogg`, `admiralbob77_-_Choice_-_Drum-bass.ogg`, `sorohanro_-_solo-trumpet-06.ogg`,
  `Hungarian_Dance_number_5_-_Allegro_in_F_sharp_minor_(string_orchestra).ogg`), converted with ffmpeg to 44.1 kHz 16-bit.

## Next, in order

1. **LPC (step 3):** per-frame LPC up to order 32 with quantized coefficients. Should pass FLAC on Loser.
2. **Context-mixing coder (step 4):** replace Rice with the MATTU mixer + arithmetic coder.
3. **Cascaded LMS filters + mixing (step 5).**
4. Player.
