# Status (2026-12-15)

Read this first when resuming.

## Done
- Design written: [docs/ALGORITHM.md](docs/ALGORITHM.md).
- Rust project created. `mattu-audio info file.wav` reads and prints the WAV format.

## Next
1. WAV writer and a round-trip test (WAV → samples → WAV, byte-identical).
2. Fixed predictor + Rice coding, first `.mau` size on the test file.
3. Put the 10 MB test WAV in `data/` (git-ignored), and record FLAC -8 and xz -9 sizes for it as reference.

## Results
None yet.
