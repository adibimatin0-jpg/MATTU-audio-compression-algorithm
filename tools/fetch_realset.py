"""Download a small set of freely licensed real recordings and cut test clips.

Pulls single tracks out of two public dataset zips on Google Cloud Storage
with HTTP range requests (only the needed files are read, not the whole
100 GB zip), then cuts 20 s clips into data/realset (git-ignored: audio
never goes into the repository).

  MAESTRO v3.0.0  concert piano, Yamaha Disklavier recordings
                  CC BY-NC-SA 4.0, https://magenta.tensorflow.org/datasets/maestro
  Groove v1.0.0   drum kit performances
                  CC BY 4.0, https://magenta.tensorflow.org/datasets/groove

Usage: python3 tools/fetch_realset.py [OUTDIR]   (default data/realset)
Then:  python3 tools/eval_set.py data/realset --kbps 64,80,96,128 \\
         --codecs opus,mal --match
"""
import io, os, sys, tempfile, urllib.request, wave, zipfile

MAESTRO = "https://storage.googleapis.com/magentadata/datasets/maestro/v3.0.0/maestro-v3.0.0.zip"
GROOVE = "https://storage.googleapis.com/magentadata/datasets/groove/groove-v1.0.0.zip"
DEBUSSY = "maestro-v3.0.0/2008/MIDI-Unprocessed_10_R3_2008_01-05_ORIG_MID--AUDIO_10_R3_2008_wav--4.wav"
CHOPIN = "maestro-v3.0.0/2004/MIDI-Unprocessed_SMF_05_R1_2004_01_ORIG_MID--AUDIO_05_R1_2004_03_Track03_wav.wav"
FUNK = "groove/drummer8/session1/11_neworleans-funk_82_beat_4-4.wav"

# (zip url, member, clip name, start second); every clip is 20 s
CLIPS = [
    (MAESTRO, DEBUSSY, "piano_debussy_95", 95),    # Feux d'artifice, quiet
    (MAESTRO, DEBUSSY, "piano_debussy_165", 165),  # Feux d'artifice, loud
    (MAESTRO, CHOPIN, "piano_chopin_60", 60),      # Etude Op. 25
    (GROOVE, FUNK, "drums_funk_40", 40),           # New Orleans funk, 82 bpm
]
DUR = 20


class HttpFile(io.RawIOBase):
    """Read-only seekable file over HTTP range requests."""

    def __init__(self, url):
        self.url, self.pos = url, 0
        req = urllib.request.Request(url, method="HEAD")
        self.size = int(urllib.request.urlopen(req).headers["Content-Length"])

    def readable(self):
        return True

    def seekable(self):
        return True

    def tell(self):
        return self.pos

    def seek(self, off, whence=0):
        self.pos = off if whence == 0 else self.pos + off if whence == 1 else self.size + off
        return self.pos

    def readinto(self, b):
        if self.pos >= self.size:
            return 0
        end = min(self.size, self.pos + len(b)) - 1
        req = urllib.request.Request(self.url, headers={"Range": f"bytes={self.pos}-{end}"})
        data = urllib.request.urlopen(req).read()
        b[: len(data)] = data
        self.pos += len(data)
        return len(data)


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "data/realset"
    os.makedirs(out, exist_ok=True)
    zips, tracks = {}, {}
    with tempfile.TemporaryDirectory() as tmp:
        for url, member, name, t0 in CLIPS:
            dst = os.path.join(out, name + ".wav")
            if os.path.exists(dst):
                print("have", dst)
                continue
            if member not in tracks:
                if url not in zips:
                    zips[url] = zipfile.ZipFile(io.BufferedReader(HttpFile(url), 1 << 20))
                tracks[member] = os.path.join(tmp, os.path.basename(member))
                print("fetch", member)
                with zips[url].open(member) as f, open(tracks[member], "wb") as o:
                    while chunk := f.read(1 << 22):
                        o.write(chunk)
            w = wave.open(tracks[member])
            rate = w.getframerate()
            w.setpos(int(t0 * rate))
            frames = w.readframes(DUR * rate)
            with wave.open(dst, "wb") as o:
                o.setparams(w.getparams())
                o.writeframes(frames)
            print("wrote", dst)


if __name__ == "__main__":
    main()
