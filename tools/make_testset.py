"""Synthetic test clips for the lossy codec: the classic hard cases, made
from scratch so they carry no licence and can be rebuilt anywhere.

Writes 10-second 44.1 kHz 16-bit stereo WAVs to the given folder:
  castanets  sharp clicks in silence: pre-echo
  glock      inharmonic bell tones, long decays: tonal accuracy
  harpsi     plucked strings (Karplus-Strong), bright chords
  applause   dense random claps: noise-like, wide stereo
  pad        detuned sustained chord with vibrato, wide stereo
  groove     kick, bass line and hi-hats: bass and transients
  voice      sung vowels (pulse train through formants) and sibilants
  piano      decaying notes with inharmonic partials and soft attacks

Deterministic (fixed seed). Real music is still needed: these are tests,
not a stand-in for songs.

Usage: python3 tools/make_testset.py data/testset
"""
import os, sys, wave
import numpy as np

SR = 44100
T = 10.0
N = int(SR * T)
rng = np.random.default_rng(20261216)
t = np.arange(N) / SR


def write(path, left, right=None):
    right = left if right is None else right
    x = np.stack([left, right], axis=1)
    x = x / max(1e-9, np.abs(x).max()) * 0.7  # peak -3 dB
    w = wave.open(path, 'wb')
    w.setnchannels(2)
    w.setsampwidth(2)
    w.setframerate(SR)
    w.writeframes(np.round(x * 32767).astype('<i2').tobytes())
    w.close()


def onepole_hp(x, fc):
    a = np.exp(-2 * np.pi * fc / SR)
    y = np.zeros_like(x)
    prev_x = prev_y = 0.0
    for i, v in enumerate(x):
        prev_y = a * (prev_y + v - prev_x)
        prev_x = v
        y[i] = prev_y
    return y


def biquad_bp(x, fc, q):
    w0 = 2 * np.pi * fc / SR
    al = np.sin(w0) / (2 * q)
    b0, b2 = al, -al
    a0, a1, a2 = 1 + al, -2 * np.cos(w0), 1 - al
    b0, b2, a1, a2 = b0 / a0, b2 / a0, a1 / a0, a2 / a0
    y = np.zeros_like(x)
    x1 = x2 = y1 = y2 = 0.0
    for i, v in enumerate(x):
        o = b0 * v + b2 * x2 - a1 * y1 - a2 * y2
        x2, x1, y2, y1 = x1, v, y1, o
        y[i] = o
    return y


def burst(length, decay_ms, bright=True):
    n = int(length)
    env = np.exp(-np.arange(n) / (decay_ms * SR / 1000))
    s = rng.standard_normal(n) * env
    return np.diff(s, prepend=0) if bright else s


def castanets():
    out = [np.zeros(N), np.zeros(N)]
    pos = 0.3
    while pos < T - 0.2:
        for c in range(2):
            b = burst(0.03 * SR, 3) * (1.0 if c == 0 else 0.8)
            i = int(pos * SR) + c * 40
            out[c][i:i + len(b)] += b
        pos += rng.choice([0.12, 0.12, 0.24, 0.36, 0.06])
    floor = rng.standard_normal(N) * 1e-4
    return out[0] + floor, out[1] + floor


def glock():
    out = np.zeros(N)
    notes = [72, 76, 79, 84, 83, 79, 76, 74, 72, 79, 88, 86]
    for k, n in enumerate(notes):
        f0 = 440 * 2 ** ((n - 69) / 12)
        s = int((0.2 + 0.8 * k) * SR)
        tt = np.arange(N - s) / SR
        for ratio, amp, dec in ((1, 1, 2.5), (2.76, 0.5, 1.2), (5.40, 0.25, 0.6), (8.93, 0.12, 0.3)):
            if f0 * ratio < 20000:
                out[s:] += amp * np.sin(2 * np.pi * f0 * ratio * tt) * np.exp(-tt / dec)
    return out, np.roll(out, 300) * 0.9


def karplus(f0, dur, bright=0.5):
    n = int(dur * SR)
    p = int(SR / f0)
    buf = rng.uniform(-1, 1, p)
    y = np.zeros(n)
    for i in range(n):
        y[i] = buf[i % p]
        buf[i % p] = 0.5 * (buf[i % p] + buf[(i + 1) % p]) * (0.996 + 0.003 * bright)
    return y


def harpsi():
    L, R = np.zeros(N), np.zeros(N)
    chords = [(57, 60, 64), (55, 59, 62), (53, 57, 60), (52, 56, 59)]
    for k in range(8):
        for j, n in enumerate(chords[k % 4]):
            f0 = 440 * 2 ** ((n - 69) / 12)
            s = int((0.1 + 1.2 * k + 0.03 * j) * SR)
            y = karplus(f0, min(1.5, T - s / SR))
            pan = 0.3 + 0.2 * j
            L[s:s + len(y)] += y * (1 - pan)
            R[s:s + len(y)] += y * pan
    return L, R


def applause():
    out = [np.zeros(N), np.zeros(N)]
    for _ in range(2500):
        c = rng.integers(2)
        s = rng.integers(0, N - 2000)
        b = burst(1500, rng.uniform(2, 8)) * rng.uniform(0.2, 1.0)
        out[c][s:s + len(b)] += b
        out[1 - c][s:s + len(b)] += b * rng.uniform(0, 0.4)
    return out[0], out[1]


def pad():
    L, R = np.zeros(N), np.zeros(N)
    vib = 1 + 0.004 * np.sin(2 * np.pi * 5.2 * t)
    for n in (48, 55, 60, 64, 67, 71):
        f0 = 440 * 2 ** ((n - 69) / 12)
        for det, side in ((-0.003, 0), (0.003, 1)):
            ph = 2 * np.pi * np.cumsum(f0 * (1 + det) * vib) / SR
            saw = sum(np.sin(h * ph) / h for h in range(1, 20) if f0 * h < 16000)
            (L if side == 0 else R)[:] += saw
    env = np.minimum(1, t / 1.5) * np.minimum(1, (T - t) / 1.0)
    return L * env, R * env


def groove():
    out = np.zeros(N)
    beat = 60 / 110
    bass_notes = [36, 36, 43, 41]
    for k in range(int(T / beat)):
        s = int(k * beat * SR)
        tt = np.arange(min(int(0.4 * SR), N - s)) / SR
        if k % 2 == 0:  # kick: falling sine
            f = 50 + 120 * np.exp(-tt / 0.03)
            out[s:s + len(tt)] += 1.2 * np.sin(2 * np.pi * np.cumsum(f) / SR) * np.exp(-tt / 0.18)
        f0 = 440 * 2 ** ((bass_notes[(k // 2) % 4] - 69) / 12)
        out[s:s + len(tt)] += 0.6 * np.tanh(3 * np.sin(2 * np.pi * f0 * tt)) * np.exp(-tt / 0.3)
        for h in (0, 0.5):  # hats on eighths
            i = s + int(h * beat * SR)
            b = burst(0.05 * SR, 8) * 0.15
            b = b[:max(0, min(len(b), N - i))]
            out[i:i + len(b)] += b
    return out, out


def voice():
    out = np.zeros(N)
    f0 = 140 * (1 + 0.25 * np.sin(2 * np.pi * 0.15 * t)) * (1 + 0.006 * np.sin(2 * np.pi * 5.5 * t))
    ph = np.cumsum(f0) / SR
    pulses = np.diff(np.floor(ph), prepend=0)  # one impulse per period
    src = np.convolve(pulses, np.exp(-np.arange(60) / 12.0))[:N]
    vowels = [(730, 1090, 2440), (270, 2290, 3010), (300, 870, 2240), (530, 1840, 2480)]
    seg = N // 8
    for k in range(8):
        a, b = k * seg, (k + 1) * seg
        if k % 3 == 2:  # sibilant: high-passed noise ("s")
            n = rng.standard_normal(b - a)
            out[a:b] = onepole_hp(onepole_hp(n, 4000), 4000) * 0.4
            continue
        fs = vowels[k % 4]
        x = src[a:b]
        out[a:b] = sum(biquad_bp(x, f, 8) * g for f, g in zip(fs, (1, 0.6, 0.3)))
        ramp = np.minimum(1, np.minimum(np.arange(b - a), np.arange(b - a)[::-1]) / 800)
        out[a:b] *= ramp
    return out, out


def piano():
    L, R = np.zeros(N), np.zeros(N)
    notes = [60, 64, 67, 72, 71, 67, 64, 62, 60, 55, 48, 52]
    for k, n in enumerate(notes):
        f0 = 440 * 2 ** ((n - 69) / 12)
        s = int((0.15 + 0.8 * k) * SR)
        tt = np.arange(N - s) / SR
        y = np.zeros(len(tt))
        for h in range(1, 25):
            f = f0 * h * np.sqrt(1 + 0.0004 * h * h)
            if f > 18000:
                break
            y += np.sin(2 * np.pi * f * tt) / h ** 1.3 * np.exp(-tt * (0.6 + 0.25 * h))
        y *= np.minimum(1, tt / 0.004)
        pan = (n - 48) / 30
        L[s:] += y * (1 - pan)
        R[s:] += y * pan
    return L, R


CLIPS = dict(castanets=castanets, glock=glock, harpsi=harpsi, applause=applause,
             pad=pad, groove=groove, voice=voice, piano=piano)

if __name__ == '__main__':
    out = sys.argv[1] if len(sys.argv) > 1 else 'data/testset'
    os.makedirs(out, exist_ok=True)
    for name, f in CLIPS.items():
        write(os.path.join(out, f'synth_{name}.wav'), *f())
        print('wrote', os.path.join(out, f'synth_{name}.wav'))
