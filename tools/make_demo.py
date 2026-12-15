"""Synthesize the player's demo track: 10 s of original music, 44.1 kHz
16-bit stereo, with no third-party samples (plucked-string arpeggios,
bass, drums and a stereo echo).

Usage: python3 tools/make_demo.py out.wav   (needs numpy; deterministic)
Then: mattu-audio c out.wav player/demo.mau
"""
import numpy as np, sys, wave

SR, BPM, BARS = 44100, 100, 4
beat = 60 / BPM
n = int(SR * beat * 4 * BARS) + SR  # plus one second of tail
L = np.zeros(n); R = np.zeros(n)
rng = np.random.default_rng(7)

def hz(midi):
    return 440 * 2 ** ((midi - 69) / 12)

def pluck(freq, dur, bright=0.5):
    """Karplus-Strong plucked string."""
    p = int(SR / freq)
    buf = rng.uniform(-1, 1, p)
    out = np.empty(int(SR * dur))
    for i in range(len(out)):
        out[i] = buf[i % p]
        j = (i + 1) % p
        buf[i % p] = 0.996 * (bright * buf[i % p] + (1 - bright) * buf[j])
    return out * np.linspace(1, 0, len(out)) ** 0.5

def add(sig, t, gain, pan):
    i = int(t * SR)
    m = min(len(sig), n - i)
    L[i:i + m] += sig[:m] * gain * (1 - pan)
    R[i:i + m] += sig[:m] * gain * (1 + pan)

# chords as MIDI notes: Am, F, C, E
chords = [[57, 60, 64, 69], [53, 57, 60, 65], [48, 55, 60, 64], [52, 56, 59, 64]]
for bar, ch in enumerate(chords):
    t0 = bar * 4 * beat
    order = ch + ch[::-1][1:3] + [ch[0] + 12]
    for k in range(8):  # eighth-note arpeggio
        note = order[k % len(order)]
        add(pluck(hz(note), 1.6), t0 + k * beat / 2, 0.16, -0.35 + 0.1 * (k % 4))
    for k in (0, 2.5):  # bass
        dur = 1.2
        t = np.arange(int(SR * dur)) / SR
        f = hz(ch[0] - 12)
        b = (np.sin(2 * np.pi * f * t) + 0.3 * np.sin(4 * np.pi * f * t)) * np.exp(-t * 2.2)
        add(b, t0 + k * beat, 0.30, 0.0)
    for k in range(4):  # kick on beats, hat on off-beats
        t = np.arange(int(SR * 0.35)) / SR
        kick = np.sin(2 * np.pi * (45 * t + 60 * (1 - np.exp(-t * 30)) / 30)) * np.exp(-t * 9)
        add(kick, t0 + k * beat, 0.42, 0.0)
        hat = np.diff(rng.uniform(-1, 1, int(SR * 0.06)), prepend=0) * np.exp(-np.arange(int(SR * 0.06)) / SR * 70)
        add(hat, t0 + (k + 0.5) * beat, 0.10, 0.4)

# stereo echo: dotted eighth, crossed channels
d = int(SR * beat * 0.75)
for _ in range(3):
    L[d:] += 0.28 * R[:-d].copy(); R[d:] += 0.28 * L[:-d].copy()

x = np.stack([L, R], 1)
x *= 0.85 * 32767 / np.abs(x).max()
fade = int(SR * 0.8)
x[-fade:] *= np.linspace(1, 0, fade)[:, None]
pcm = np.clip(np.round(x), -32768, 32767).astype('<i2')

w = wave.open(sys.argv[1], 'wb')
w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR)
w.writeframes(pcm.tobytes()); w.close()
print(f"{sys.argv[1]}: {len(pcm) / SR:.1f} s")
