"""Make a blind A/B listening kit: the original clip plus two decoded
versions in random order, with an answer file to open afterwards.

All three WAVs are cut to the same stretch, aligned to the original
(codecs add delay), and written with identical headers and no metadata, so
nothing but the sound gives the answer away.

Usage: python3 tools/abx_kit.py original.wav first.wav second.wav OUTDIR \\
         [--start 60] [--dur 30] [--names "MP3 128,MATTU 112"]
"""
import argparse, os, random, sys, wave
import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from nmr_meter import load, align  # noqa: E402


def write(path, x, sr):
    w = wave.open(path, 'wb')
    w.setnchannels(x.shape[1])
    w.setsampwidth(2)
    w.setframerate(sr)
    w.writeframes(np.clip(np.round(x), -32768, 32767).astype('<i2').tobytes())
    w.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('original')
    ap.add_argument('first')
    ap.add_argument('second')
    ap.add_argument('out')
    ap.add_argument('--start', type=float, default=0)
    ap.add_argument('--dur', type=float, default=30)
    ap.add_argument('--names', default='')
    ap.add_argument('--title', default='clip')
    o = ap.parse_args()
    names = o.names.split(',') if o.names else [os.path.basename(o.first), os.path.basename(o.second)]
    ref, sr = load(o.original)
    a0, s0 = int(o.start * sr), int((o.start + o.dur) * sr)
    cuts = []
    for p in (o.first, o.second):
        d, _ = load(p)
        r, d, _ = align(ref, d)
        cuts.append(d[a0:s0])
    n = min(len(c) for c in cuts)
    fade = np.minimum(1, np.minimum(np.arange(n), np.arange(n)[::-1]) / (0.01 * sr))[:, None]
    order = [0, 1]
    random.SystemRandom().shuffle(order)
    os.makedirs(o.out, exist_ok=True)
    write(os.path.join(o.out, f'{o.title} - original.wav'), ref[a0:a0 + n] * fade, sr)
    for label, i in zip('AB', order):
        write(os.path.join(o.out, f'{o.title} - {label}.wav'), cuts[i][:n] * fade, sr)
    with open(os.path.join(o.out, 'answer - open after listening.txt'), 'w') as f:
        f.write(f'A = {names[order[0]]}\nB = {names[order[1]]}\n')
    print('kit written to', o.out, '(answer not shown)')


if __name__ == '__main__':
    main()
