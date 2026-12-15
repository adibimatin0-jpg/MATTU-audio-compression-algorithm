"""Measure long-range repetition (loops, choruses) in a 16-bit stereo WAV.

For every 4096-sample block, whiten the signal with LPC (as the codec does),
then search the previous 10 s for the best-matching earlier block (FFT
cross-correlation). Prints the correlation and the ideal saving in bits per
sample if each block were predicted as "gain x the earlier block".

Usage: python3 tools/repetition_probe.py file.wav   (needs numpy; ~1.5 min per song)
"""
import numpy as np, sys, wave
w = wave.open(sys.argv[1]); n = w.getnframes()
s = np.frombuffer(w.readframes(n), dtype='<i2').reshape(-1, 2).astype(np.float64)
L, R = s[:, 0], s[:, 1]
B, ORD = 4096, 32
def whiten(x):
    e = np.zeros_like(x)
    for st in range(0, len(x) - B, B):
        f = x[st:st+B] * np.hanning(B)
        r = np.correlate(f, f, 'full')[B-1:B+ORD]
        # Levinson
        a = np.zeros(0); err = r[0] * (1 + 1e-9)
        for o in range(1, ORD + 1):
            k = (r[o] - a @ r[o-1:0:-1]) / err if o > 1 else r[1] / err
            a = np.concatenate([a - k * a[::-1], [k]]); err *= 1 - k * k
        blk = x[max(0, st-ORD):st+B]
        pred = np.convolve(blk, np.concatenate([[0], a]))[:len(blk)]
        e[st:st+B] = (blk - pred)[-B:]
    return e
for name, x in [("mid", (L + R) / 2), ("side", L - R)]:
    e = whiten(x)
    MAXLAG = 441000  # 10 s
    gains, rhos, lags = [], [], []
    for st in range(44100, len(e) - B, 2 * B):
        b = e[st:st+B]
        lo = max(0, st - MAXLAG)
        past = e[lo:st]  # candidates: segments past[j:j+B], lag = st - (lo + j)
        if len(past) < 2 * B: continue
        m = 1 << int(np.ceil(np.log2(len(past) + B)))
        c = np.fft.irfft(np.fft.rfft(past, m) * np.conj(np.fft.rfft(b, m)), m)[:len(past) - B + 1]
        cs = np.concatenate([[0], np.cumsum(past ** 2)])
        en = cs[B:] - cs[:-B]
        rho = c / np.sqrt(en * (b @ b) + 1e-9)
        j = int(np.argmax(np.abs(rho)))
        r = abs(rho[j]); rhos.append(r); lags.append(st - (lo + j))
        gains.append(-0.5 * np.log2(max(1e-12, 1 - r * r)))
    rhos = np.array(rhos); g = np.array(gains)
    print(f"{name}: blocks={len(rhos)} rho median={np.median(rhos):.3f} p90={np.percentile(rhos,90):.3f} max={rhos.max():.3f}")
    print(f"  ideal saving {g.mean():.4f} bits/sample (side info ~0.007, chance level ~0.005); blocks with rho>0.3: {np.mean(rhos>0.3)*100:.1f}%")
    top = np.argsort(-rhos)[:5]
    print("  best lags (s):", [round(lags[i]/44100, 3) for i in top], "rho:", [round(rhos[i], 3) for i in top])
