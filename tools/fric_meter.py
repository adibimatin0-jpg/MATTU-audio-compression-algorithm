"""Fricative artefact meter: how well "f", "s", "sh", "ch" sounds survive.

In frames where the original is a hiss (more energy above 2.5 kHz than
below, and not silent), compare the decoded file's 2-10 kHz spectrum with
the original's in 1/3-octave bands:

  flat  mean |spectral flatness difference| in dB. Hiss is noise-like
        (flatness about -5 dB); a sparse, whistly or "birdie" rebuild has
        much lower flatness. This is the artefact NSIM cannot see.
  level mean |band level difference| in dB.
  comb  repeated structure across frequency, 2.5-11 kHz: the strongest
        autocorrelation of the log spectrum's fine structure at lags of
        150-2000 Hz, minus the original's. Copying one small patch of
        spectrum many times (high-band replication at a low split) makes
        hiss sound buzzy or metallic; real noise has none of it.

Lower is better for both. Prints the fraction of frames counted.
Usage: python3 tools/fric_meter.py original.wav decoded.wav [...more decoded]
"""
import sys
import numpy as np

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from nmr_meter import load, align  # noqa: E402

N, HOP = 1024, 256


def spec(x):
    w = np.hanning(N)
    n = 1 + max(0, len(x) - N) // HOP
    fr = np.stack([x[i * HOP:i * HOP + N] * w for i in range(n)])
    return np.abs(np.fft.rfft(fr, axis=1)) ** 2


def measure(orig, dec, rate):
    a, b = spec(orig), spec(dec)
    n = min(len(a), len(b))
    a, b = a[:n], b[:n]
    f = np.fft.rfftfreq(N, 1 / rate)
    lo, hi = a[:, (f > 100) & (f < 2500)].sum(1), a[:, (f >= 2500) & (f < 12000)].sum(1)
    tot = a.sum(1)
    fric = (hi > lo) & (tot > tot.max() * 1e-4)
    edges = 2000 * 2 ** (np.arange(0, 7) / 3)  # 2 to 8 kHz in 1/3 octaves, + one to 10k
    edges = np.append(edges, 10000)
    fd, ld = [], []
    for e0, e1 in zip(edges[:-1], edges[1:]):
        m = (f >= e0) & (f < e1)
        pa, pb = a[fric][:, m] + 1e-9, b[fric][:, m] + 1e-9
        fa = 10 * np.log10(np.exp(np.log(pa).mean(1)) / pa.mean(1))
        fb = 10 * np.log10(np.exp(np.log(pb).mean(1)) / pb.mean(1))
        fd.append(np.abs(fa - fb))
        ld.append(np.abs(10 * np.log10(pa.mean(1) / pb.mean(1))))
    return float(np.mean(fd)), float(np.mean(ld)), float(fric.mean()), fric


def comb(x, fric_frames, rate):
    """Mean over hiss frames of the peak fine-structure autocorrelation."""
    n2, w = 2048, np.hanning(2048)
    f = np.fft.rfftfreq(n2, 1 / rate)
    m = (f >= 2500) & (f < 11000)
    lags = range(int(150 / (rate / n2)), int(2000 / (rate / n2)))
    out = []
    for i in np.nonzero(fric_frames)[0]:
        c = i * HOP + N // 2 - n2 // 2
        if c < 0 or c + n2 > len(x):
            continue
        ls = np.log(np.abs(np.fft.rfft(x[c:c + n2] * w))[m] ** 2 + 1e-9)
        fine = ls - np.convolve(ls, np.ones(31) / 31, mode="same")
        fine = fine[15:-15] - fine[15:-15].mean()
        den = (fine * fine).sum()
        out.append(max((fine[:-k] * fine[k:]).sum() / den for k in lags))
    return float(np.mean(out)) if out else 0.0


def main():
    ref, rate = load(sys.argv[1])
    for p in sys.argv[2:]:
        deg, _ = load(p)
        r, d, _ = align(ref, deg)
        fl, lv, fr, ff = measure(r.mean(1), d.mean(1), rate)
        cb = comb(d.mean(1), ff, rate) - comb(r.mean(1), ff, rate)
        print(f"{p.rsplit('/', 1)[-1]:28} flat {fl:5.2f} dB  level {lv:5.2f} dB  comb {cb:+.3f}  ({100 * fr:.0f}% hiss frames)")


if __name__ == "__main__":
    main()
