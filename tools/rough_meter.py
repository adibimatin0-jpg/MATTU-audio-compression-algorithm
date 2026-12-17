"""Roughness meter: added "vibration" or warble on voices.

Inside each 1/3-octave band (200 Hz to 8 kHz) the loudness envelope is
tracked every 1.45 ms. Its fast fluctuations (20-200 Hz) are what the ear
hears as roughness, buzz or warble. A voiced original already has some (the
voice's own pitch); this meter reports how much MORE the decoded file has,
in voiced, non-silent stretches, by region:

  low 200-1000 Hz, mid 1-2.5 kHz, pres 2.5-5 kHz (presence), high 5-8 kHz

"harm": in the same voiced stretches, the correlation (0..1, higher is
better) between the decoded and original fine spectral structure (the
voice's harmonics, with the smooth envelope removed) at 1.5-5 kHz. Copied
harmonics that do not sit on the voice's own harmonic positions sound like
a vibration on the voice, and lower this.

Each roughness number is 10*log10(decoded fluctuation energy / original's), in dB,
averaged over 0.25 s segments: 0 = as smooth as the original, +3 = twice
the fluctuation. Lower is better.
Usage: python3 tools/rough_meter.py original.wav decoded.wav [...]
"""
import sys
import numpy as np

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from nmr_meter import load, align  # noqa: E402

N, HOP = 512, 64
SEG = 172  # hops per 0.25 s at 44.1 kHz
REGIONS = [("low", 200, 1000), ("mid", 1000, 2500), ("pres", 2500, 5000), ("high", 5000, 8000)]


def envelopes(x, rate):
    w = np.hanning(N)
    n = 1 + (len(x) - N) // HOP
    idx = np.arange(N)[None, :] + HOP * np.arange(n)[:, None]
    p = np.abs(np.fft.rfft(x[idx] * w, axis=1)) ** 2
    f = np.fft.rfftfreq(N, 1 / rate)
    edges = 200 * 2 ** (np.arange(0, 17) / 3)
    centres, env = [], []
    for e0, e1 in zip(edges[:-1], edges[1:]):
        m = (f >= e0) & (f < e1)
        if m.sum() == 0:
            continue
        env.append(np.sqrt(p[:, m].sum(1)))
        centres.append(np.sqrt(e0 * e1))
    return np.array(centres), np.stack(env), p, f


def fluct(e):
    """Energy of 20-200 Hz fluctuations, relative to the mean level squared."""
    fs = 1 / (HOP / 44100)
    spec = np.abs(np.fft.rfft(e - e.mean())) ** 2
    mf = np.fft.rfftfreq(len(e), 1 / fs)
    return spec[(mf >= 20) & (mf <= 200)].sum() / (e.mean() ** 2 * len(e) + 1e-12)


def measure(orig, dec, rate):
    c, eo, p, f = envelopes(orig, rate)
    _, ed, _, _ = envelopes(dec, rate)
    n = min(eo.shape[1], ed.shape[1])
    lo = p[:n, (f > 100) & (f < 1000)].sum(1)
    hi = p[:n, (f >= 2500)].sum(1)
    tot = p[:n].sum(1)
    voiced = (lo > hi) & (tot > tot.max() * 1e-3)
    out = {}
    for name, a, b in REGIONS:
        bands = np.nonzero((c >= a) & (c < b))[0]
        r = []
        for s0 in range(0, n - SEG, SEG):
            if voiced[s0:s0 + SEG].mean() < 0.8:
                continue
            for k in bands:
                fo, fd = fluct(eo[k, s0:s0 + SEG]), fluct(ed[k, s0:s0 + SEG])
                r.append(10 * np.log10((fd + 1e-6) / (fo + 1e-6)))
        out[name] = float(np.mean(r)) if r else float("nan")
    return out


def harm(orig, dec, rate):
    n2, w = 4096, np.hanning(4096)
    f = np.fft.rfftfreq(n2, 1 / rate)
    m = (f >= 1500) & (f < 5000)
    lo_m, hi_m = (f > 100) & (f < 1000), f >= 2500
    cs = []
    for c in range(0, min(len(orig), len(dec)) - n2, 1024):
        a = np.abs(np.fft.rfft(orig[c:c + n2] * w)) ** 2
        if not (a[lo_m].sum() > a[hi_m].sum() and a.sum() > 1e9):
            continue
        b = np.abs(np.fft.rfft(dec[c:c + n2] * w)) ** 2
        fa, fb = [np.log(v[m] + 1e-3) for v in (a, b)]
        fa = fa - np.convolve(fa, np.ones(41) / 41, mode="same")
        fb = fb - np.convolve(fb, np.ones(41) / 41, mode="same")
        fa, fb = fa[20:-20], fb[20:-20]
        cs.append(np.corrcoef(fa, fb)[0, 1])
    return float(np.mean(cs)) if cs else float("nan")


def main():
    ref, rate = load(sys.argv[1])
    print(f"{'file':28} " + " ".join(f"{n:>6}" for n, _, _ in REGIONS) + "    harm")
    for p in sys.argv[2:]:
        deg, _ = load(p)
        r, d, _ = align(ref, deg)
        m = measure(r.mean(1), d.mean(1), rate)
        print(f"{p.rsplit('/', 1)[-1][:28]:28} " + " ".join(f"{m[n]:+6.2f}" for n, _, _ in REGIONS)
              + f"   {harm(r.mean(1), d.mean(1), rate):.3f}")


if __name__ == "__main__":
    main()
