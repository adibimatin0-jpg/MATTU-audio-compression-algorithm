"""Score codecs on a folder of test clips with both meters.

For every clip and bitrate: encode, decode, then measure NSIM
(tools/sim_meter.py, higher is better) and NMR (tools/nmr_meter.py, lower
is better). Prints one row per codec and bitrate with the means over all
clips, the real bitrate, and the worst clip.

Codecs:  opus, mp3 (ffmpeg), mal (target/release/mattu-audio, or the
binary given with --mal BIN; name it with --tag to compare two builds).
With --match, MATTU is encoded per clip at the bitrate Opus really used
(Opus VBR often overshoots its target by 20-50% on hard clips), so both
are compared at the same file size; the kbps column stays the nominal one.
Decoded files are cached in the work folder (by codec, tag, clip, kbps),
so re-running only encodes what changed: delete the folder, or pass
--fresh, after changing a codec.

Usage: python3 tools/eval_set.py data/testset --kbps 64,96,128 \\
         --codecs opus,mal [--mal path/to/mattu-audio --tag new] [--work DIR]
         [--per-clip]
"""
import argparse, glob, os, subprocess, sys
from concurrent.futures import ProcessPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import nmr_meter  # noqa: E402
import sim_meter  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def run(cmd):
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def job(a):
    clip, codec, tag, kbps, work, mal, target = a
    name = os.path.splitext(os.path.basename(clip))[0]
    suffix = f'm{target:.2f}' if codec == 'mal' and target != kbps else ''
    base = os.path.join(work, f'{codec}-{tag}-{name}-{kbps}{suffix}')
    wav = base + '.wav'
    if not os.path.exists(wav):
        if codec == 'opus':
            enc = base + '.opus'
            run(['ffmpeg', '-y', '-i', clip, '-c:a', 'libopus', '-b:a', f'{kbps}k', enc])
            run(['ffmpeg', '-y', '-i', enc, '-ar', '44100', wav])
        elif codec == 'mp3':
            enc = base + '.mp3'
            run(['ffmpeg', '-y', '-i', clip, '-c:a', 'libmp3lame', '-b:a', f'{kbps}k', enc])
            run(['ffmpeg', '-y', '-i', enc, wav])
        else:
            enc = base + '.mal'
            run([mal, 'lc', clip, enc, f'{target:.2f}'])
            run([mal, 'ld', enc, wav])
        with open(base + '.size', 'w') as f:
            f.write(str(os.path.getsize(enc)))
    size = int(open(base + '.size').read())
    ref, sr = nmr_meter.load(clip)
    deg, _ = nmr_meter.load(wav)
    r, d, _ = nmr_meter.align(ref, deg)
    nsim, worst, reg = sim_meter.measure(r, d, sr)
    nmr, bad, _ = nmr_meter.meter(r, d, sr)
    secs = len(ref) / sr
    return dict(clip=name, codec=codec, tag=tag, kbps=kbps, real=size * 8 / secs / 1000,
                nsim=nsim, worst=worst, nmr=nmr, bad=bad, **reg)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('folder')
    ap.add_argument('--kbps', default='64,96,128')
    ap.add_argument('--codecs', default='opus,mal')
    ap.add_argument('--mal', default=os.path.join(ROOT, 'target/release/mattu-audio'))
    ap.add_argument('--tag', default='cur')
    ap.add_argument('--work', default='/tmp/mattu_eval')
    ap.add_argument('--fresh', action='store_true', help='re-encode this tag')
    ap.add_argument('--per-clip', action='store_true')
    ap.add_argument('--match', action='store_true', help='MATTU at the real Opus bitrate of each clip')
    o = ap.parse_args()
    os.makedirs(o.work, exist_ok=True)
    clips = sorted(glob.glob(os.path.join(o.folder, '*.wav')))
    kbps = [int(k) for k in o.kbps.split(',')]
    jobs = []
    codecs = o.codecs.split(',')
    opus_real = {}
    if o.match:
        if 'opus' not in codecs:
            codecs.insert(0, 'opus')
        with ProcessPoolExecutor() as ex:
            pre = list(ex.map(job, [(c, 'opus', 'ref', k, o.work, o.mal, k) for k in kbps for c in clips]))
        opus_real = {(r['clip'], r['kbps']): r['real'] for r in pre}
    o.codecs = ','.join(codecs)
    for codec in codecs:
        tag = o.tag if codec == 'mal' else 'ref'
        for k in kbps:
            for c in clips:
                if o.fresh and codec == 'mal':
                    name = os.path.splitext(os.path.basename(c))[0]
                    for p in glob.glob(os.path.join(o.work, f'{codec}-{tag}-{name}-{k}*.wav')):
                        os.remove(p)
                name = os.path.splitext(os.path.basename(c))[0]
                target = opus_real.get((name, k), k) if codec == 'mal' else k
                jobs.append((c, codec, tag, k, o.work, o.mal, target))
    with ProcessPoolExecutor() as ex:
        res = list(ex.map(job, jobs))
    if o.per_clip:
        print(f"{'clip':18} {'codec':10} {'kbps':>5} {'real':>6} {'NSIM':>7} {'worst1s':>8} {'NMR':>7} {'bad%':>6}  bass   mid    high   air")
        for r in res:
            print(f"{r['clip']:18} {r['codec'] + '-' + r['tag']:10} {r['kbps']:5} {r['real']:6.1f} {r['nsim']:7.4f} {r['worst']:8.4f} {r['nmr']:7.2f} {r['bad']:6.1f}  "
                  f"{r['bass']:.3f}  {r['mid']:.3f}  {r['high']:.3f}  {r['air']:.3f}")
        print()
    # real music and synthetic clips (synth_*) separately: the synthetic
    # ones are sparse and easy for an adaptive coder, so they must not decide
    groups = [('all clips', lambda r: True), ('real music', lambda r: not r['clip'].startswith('synth_')),
              ('synthetic', lambda r: r['clip'].startswith('synth_'))]
    for gname, gf in groups:
      if not any(gf(r) for r in res):
        continue
      print(f"\n[{gname}]")
      print(f"{'codec':10} {'kbps':>5} {'real':>6} {'NSIM':>7} {'worst clip':>22} {'NMR':>7} {'bad%':>6}  bass   mid    high   air")
      for codec in o.codecs.split(','):
        for k in kbps:
            rs = [r for r in res if r['codec'] == codec and r['kbps'] == k and gf(r)]
            m = lambda key: sum(r[key] for r in rs) / len(rs)
            w = min(rs, key=lambda r: r['nsim'])
            print(f"{codec + '-' + rs[0]['tag']:10} {k:5} {m('real'):6.1f} {m('nsim'):7.4f} {w['clip'][:14]:>14} {w['nsim']:.4f} {m('nmr'):7.2f} {m('bad'):6.1f}  "
                  f"{m('bass'):.3f}  {m('mid'):.3f}  {m('high'):.3f}  {m('air'):.3f}")


if __name__ == '__main__':
    main()
