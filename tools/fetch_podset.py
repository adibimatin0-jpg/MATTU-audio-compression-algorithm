"""Build podcast-style speech clips for testing low bitrates.

Speech: the EARS dataset (anechoic 48 kHz studio speech, CC BY-NC 4.0,
https://github.com/facebookresearch/ears_dataset). Only one free-form
speech file per speaker is read out of each release zip, with HTTP range
requests. Clips are 30 s of mono 44.1 kHz 16-bit, loudness-normalized to
-16 LUFS like a published podcast. The third clip puts a drum groove
(Groove dataset, see fetch_realset.py) 20 dB under the voice, like a music
bed. Output goes to data/podset (git-ignored). Needs ffmpeg.

Usage: python3 tools/fetch_podset.py [OUTDIR]   (default data/podset)
Then:  python3 tools/eval_set.py data/podset --kbps 16,24,32,48,64 \\
         --codecs opus,mp3,mal --match
"""
import io, os, subprocess, sys, tempfile, urllib.request, zipfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from fetch_realset import GROOVE, FUNK, HttpFile  # noqa: E402

EARS = "https://github.com/facebookresearch/ears_dataset/releases/download/dataset/{}.zip"
SPEAKERS = ["p001", "p002"]
START, DUR = 20, 30


def extract(url, member, dst):
    # GitHub release links redirect; range requests go to the final URL
    real = urllib.request.urlopen(urllib.request.Request(url, method="HEAD")).geturl()
    z = zipfile.ZipFile(io.BufferedReader(HttpFile(real), 1 << 20))
    with z.open(member) as f, open(dst, "wb") as o:
        while chunk := f.read(1 << 22):
            o.write(chunk)


def ff(*args):
    subprocess.run(["ffmpeg", "-v", "error", "-y", *args], check=True)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "data/podset"
    os.makedirs(out, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for sp in SPEAKERS:
            raw = os.path.join(tmp, sp + ".wav")
            print("fetch", sp)
            extract(EARS.format(sp), f"{sp}/freeform_speech_01.wav", raw)
            ff("-ss", str(START), "-t", str(DUR), "-i", raw,
               "-af", "loudnorm=I=-16:TP=-1.5:LRA=11,aresample=44100",
               "-ac", "1", "-c:a", "pcm_s16le", os.path.join(out, f"speech_{sp}.wav"))
        drums = os.path.join(tmp, "drums.wav")
        print("fetch drums")
        extract(GROOVE, FUNK, drums)
        ff("-i", os.path.join(out, "speech_p001.wav"), "-ss", "40", "-t", str(DUR), "-i", drums,
           "-filter_complex",
           "[1:a]aresample=44100,pan=mono|c0=0.5*c0+0.5*c1,volume=-20dB[m];"
           "[0:a][m]amix=inputs=2:normalize=0[o]",
           "-map", "[o]", "-c:a", "pcm_s16le", os.path.join(out, "speech_music_bed.wav"))
        print("wrote", out)


if __name__ == "__main__":
    main()
