"""Independent noise-to-mask ratio (NMR) meter for lossy audio.

Compares a decoded file with the original. Built differently from the
encoder's psychoacoustic model on purpose (FFT instead of MDCT, Schroeder
spreading, 109 bands of 0.25 Bark, ATH at 92 dB SPL full scale), so it does
not just reward what the MATTU encoder optimizes. Same idea as the NMR-based
measures in PEAQ (ITU-R BS.1387), much simpler: treat it as a guide, not a
listening test.

Prints:
  NMR mean  - average over frames of the noise-to-mask ratio in dB, averaged
              over bands in the power domain (lower is better; < 0 = masked)
  bad frames - % of frames where some band's noise exceeds the mask by
              > 1.5 dB (PEAQ's "relative disturbed frames", lower is better)
  max band   - frequency band (kHz) where noise is most often audible

Usage: python3 tools/nmr_meter.py original.wav decoded.wav [more decoded ...]
       (needs numpy; files are aligned automatically by cross-correlation)
"""
import sys, wave
import numpy as np

def load(p):
    w = wave.open(p)
    ch, n, sr = w.getnchannels(), w.getnframes(), w.getframerate()
    x = np.frombuffer(w.readframes(n), dtype='<i2').astype(np.float64).reshape(-1, ch)
    return x, sr

def align(ref, deg):
    """Shift deg to line up with ref (codecs add delay)."""
    a = ref[:, 0][: 44100 * 20]
    b = deg[:, 0][: 44100 * 20 + 8192]
    m = 1 << int(np.ceil(np.log2(len(a) + len(b))))
    c = np.fft.irfft(np.fft.rfft(b, m) * np.conj(np.fft.rfft(a, m)), m)
    lag = int(np.argmax(c[:8192]))
    deg = deg[lag:]
    n = min(len(ref), len(deg))
    return ref[:n], deg[:n], lag

def bark(f):
    return 13 * np.arctan(0.00076 * f) + 3.5 * np.arctan((f / 7500) ** 2)

def meter(ref, deg, sr, N=2048):
    hop = N // 2
    win = np.hanning(N)
    f = np.fft.rfftfreq(N, 1 / sr)
    z = bark(f)
    edges = np.arange(0, z.max() + 0.25, 0.25)
    band = np.clip(np.digitize(z, edges) - 1, 0, len(edges) - 2)
    nb = len(edges) - 1
    zc = (edges[:-1] + edges[1:]) / 2
    # Schroeder spreading function (dB) between band centers
    dz = zc[:, None] - zc[None, :]  # maskee - masker
    sf_db = 15.81 + 7.5 * (dz + 0.474) - 17.5 * np.sqrt(1 + (dz + 0.474) ** 2)
    S = 10 ** (sf_db / 10)
    # threshold in quiet, 92 dB SPL = full-scale sine (a little stricter than 96)
    fk = np.maximum(f / 1000, 0.02)
    ath_db = 3.64 * fk ** -0.8 - 6.5 * np.exp(-0.6 * (fk - 3.3) ** 2) + 1e-3 * fk ** 4
    fs_power = (32768 ** 2 / 2) * (np.sum(win) ** 2) / 4  # FFT bin power of a full-scale sine
    ath_bin = fs_power * 10 ** ((ath_db - 92) / 10)
    ath_band = np.array([ath_bin[band == i].min() if np.any(band == i) else np.inf for i in range(nb)])
    nmrs, bad, worst = [], 0, np.zeros(nb)
    frames = 0
    for c in range(ref.shape[1]):
        for s in range(0, len(ref) - N, hop):
            X = np.fft.rfft(ref[s:s + N, c] * win)
            Y = np.fft.rfft(deg[s:s + N, c] * win)
            P = np.abs(X) ** 2
            if P.sum() < fs_power * 1e-7:  # skip near-silence
                continue
            D = np.abs(X - Y) ** 2
            Eb = np.bincount(band, P, nb)
            Nb = np.bincount(band, D, nb)
            # tonality per band from spectral flatness
            lg = np.bincount(band, np.log(P + 1e-9), nb) / np.maximum(np.bincount(band, minlength=nb), 1)
            am = Eb / np.maximum(np.bincount(band, minlength=nb), 1)
            sfm = 10 * (lg - np.log(am + 1e-9)) / np.log(10)
            t = np.clip(sfm / -30, 0, 1)
            off = t * (14.5 + zc) + (1 - t) * 5.5
            mask = np.maximum((S @ Eb) * 10 ** (-off / 10), ath_band)
            r = Nb / mask
            valid = np.isfinite(mask)
            nmrs.append(10 * np.log10(np.mean(r[valid]) + 1e-12))
            over = 10 * np.log10(r[valid] + 1e-12) > 1.5
            bad += over.any()
            worst[valid] += over
            frames += 1
    hi = edges[np.argmax(worst) + 1]
    khz = f[np.argmax(z >= hi)] / 1000 if np.any(z >= hi) else 0
    return np.mean(nmrs), 100 * bad / max(frames, 1), khz

if __name__ == '__main__':
    ref, sr = load(sys.argv[1])
    print(f"{'file':40} {'NMR mean':>9} {'bad frames':>11} {'worst band':>11}")
    for p in sys.argv[2:]:
        deg, sr2 = load(p)
        r, d, lag = align(ref, deg)
        nmr, bad, khz = meter(r, d, sr)
        print(f"{p.split('/')[-1][:40]:40} {nmr:8.2f}  {bad:9.1f}%  {khz:8.1f} kHz   (delay {lag})")
