"""Spectro-temporal similarity meter (NSIM), in the style of ViSQOL.

Why a second meter: tools/nmr_meter.py counts every sample-level difference
from the original as noise. Noise filling and band replication (see
docs/LOSSY_PLAN.md) deliberately put back noise or copied spectrum that
*sounds* like the original but differs sample by sample, so NMR punishes
exactly the tools that help the most. This meter compares what the ear gets
instead: loudness over time in auditory bands, not waveforms.

How (a simplified ViSQOL v3, audio mode; not calibrated to MOS):
  - STFT (2048 Hann, hop 512) of each channel, power summed into 32 bands
    spaced evenly on the ERB scale from 50 Hz to 20 kHz -> dB spectrogram.
  - Per-band floor at the threshold of hearing (full-scale sine = 92 dB SPL,
    as in nmr_meter) or 70 dB under the loudest cell, whichever is higher,
    so inaudible detail (quiet treble, say) is ignored.
  - NSIM (structural similarity for spectrograms, Hines et al.) over a 3x3
    Gaussian neighbourhood in time x band; mean over frames that are not
    silent in the reference.
  - Scores per region: bass < 500 Hz, mid 0.5-4 kHz, high 4-10 kHz, air > 10 kHz.

Prints NSIM (1.0 = identical, higher is better), the worst one-second
stretch, and the region scores. Numbers are comparable between codecs on the
same clip; they are not ViSQOL MOS values.

Usage: python3 tools/sim_meter.py original.wav decoded.wav [more decoded ...]
       (needs numpy; aligned by cross-correlation like nmr_meter)
"""
import os, sys
import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from nmr_meter import load, align  # noqa: E402

NB = 32
REGIONS = (('bass', 0, 500), ('mid', 500, 4000), ('high', 4000, 10000), ('air', 10000, 1e9))


def erb_rate(f):
    return 21.4 * np.log10(1 + 0.00437 * f)


def filterbank(sr, N):
    f = np.fft.rfftfreq(N, 1 / sr)
    top = min(20000.0, sr / 2 * 0.98)
    e = np.linspace(erb_rate(50.0), erb_rate(top), NB + 2)
    W = np.zeros((NB, len(f)))
    ef = erb_rate(f)
    for i in range(NB):
        lo, c, hi = e[i], e[i + 1], e[i + 2]
        W[i] = np.clip(np.minimum((ef - lo) / (c - lo), (hi - ef) / (hi - c)), 0, None)
    fc = (10 ** (e[1:-1] / 21.4) - 1) / 0.00437
    # threshold of hearing per band (Terhardt, full-scale sine = 92 dB SPL as
    # in nmr_meter), as the band power of a tone at that level
    k = np.maximum(fc / 1000, 0.02)
    ath_db = 3.64 * k ** -0.8 - 6.5 * np.exp(-0.6 * (k - 3.3) ** 2) + 1e-3 * k ** 4
    fs_power = (32768 ** 2 / 2) * (np.sum(np.hanning(N)) ** 2) / 4
    ath = 10 * np.log10(fs_power) + ath_db - 92
    return W, fc, ath


def spectrogram(x, sr, N=2048, hop=512):
    win = np.hanning(N)
    W, fc, ath = filterbank(sr, N)
    n = max(0, (len(x) - N) // hop + 1)
    idx = np.arange(N)[None, :] + hop * np.arange(n)[:, None]
    P = np.abs(np.fft.rfft(x[idx] * win, axis=1)) ** 2
    return 10 * np.log10(P @ W.T + 1e-3), fc, ath  # frames x bands


def gauss3(a):
    """3x3 Gaussian smoothing (sigma 0.5) with edge replication."""
    k = np.array([0.1065, 0.787, 0.1065])
    p = np.pad(a, 1, mode='edge')
    t = k[0] * p[:-2] + k[1] * p[1:-1] + k[2] * p[2:]
    return k[0] * t[:, :-2] + k[1] * t[:, 1:-1] + k[2] * t[:, 2:]


def nsim_map(R, D, L):
    c1, c2 = (0.01 * L) ** 2, (0.03 * L) ** 2
    mr, md = gauss3(R), gauss3(D)
    vr = np.maximum(gauss3(R * R) - mr * mr, 0)
    vd = np.maximum(gauss3(D * D) - md * md, 0)
    cov = gauss3(R * D) - mr * md
    return ((2 * mr * md + c1) / (mr * mr + md * md + c1)) * ((cov + c2 / 2) / (np.sqrt(vr * vd) + c2 / 2))


def measure(ref, deg, sr, hop=512):
    maps, live = [], None
    for c in range(ref.shape[1]):
        R, fc, ath = spectrogram(ref[:, c], sr, hop=hop)
        D, _, _ = spectrogram(deg[:, c], sr, hop=hop)
        # per band: what is below the threshold of hearing (or 70 dB under
        # the loudest cell) is inaudible, so it all counts as the floor
        floor = np.maximum(R.max() - 70, ath)[None, :]
        R, D = np.maximum(R, floor) - floor, np.maximum(D, floor) - floor
        maps.append(nsim_map(R, D, 70.0))
        lv = R.max(axis=1) > 10  # frame not silent in the reference
        live = lv if live is None else (live | lv)
    m = np.mean(maps, axis=0)[live]
    total = float(m.mean())
    per_sec = int(round(sr / hop))
    secs = [m[i:i + per_sec].mean() for i in range(0, len(m) - per_sec + 1, per_sec)] or [total]
    regions = {name: float(m[:, (fc >= lo) & (fc < hi)].mean()) if np.any((fc >= lo) & (fc < hi)) else float('nan')
               for name, lo, hi in REGIONS}
    return total, float(min(secs)), regions


if __name__ == '__main__':
    ref, sr = load(sys.argv[1])
    print(f"{'file':40} {'NSIM':>7} {'worst 1s':>9}  " + ' '.join(f'{n:>6}' for n, _, _ in REGIONS))
    for p in sys.argv[2:]:
        deg, _ = load(p)
        r, d, lag = align(ref, deg)
        t, w, reg = measure(r, d, sr)
        print(f"{os.path.basename(p)[:40]:40} {t:7.4f} {w:9.4f}  " + ' '.join(f'{reg[n]:6.3f}' for n, _, _ in REGIONS))
