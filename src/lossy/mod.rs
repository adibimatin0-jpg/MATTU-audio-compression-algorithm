//! MAL2: lossy MATTU audio ("MATTU Audio Lossy", `.mal`).
//!
//! Per block of M = 1024 new samples:
//! 1. Window choice: one long 2048-sample MDCT, or (when a sudden sound is
//!    detected) 8 short 256-sample MDCTs, with start/stop windows around
//!    them, as in AAC. Short blocks keep quantization noise from smearing
//!    in front of drum hits (pre-echo).
//! 2. Psychoacoustic model (`psy.rs`): allowed noise per band.
//! 3. Stereo per band: L/R or M/S, whichever needs fewer bits by a
//!    perceptual-entropy estimate.
//! 4. Each band is quantized with the coarsest step (2^(sf/4)) whose noise
//!    stays under the allowed noise; bands under the threshold become zero.
//! 5. Window type, flags, scale factors and quantized values are coded with
//!    a context-mixing model and the binary arithmetic coder of `cm.rs`.
//!
//! The bitstream is integer-only; only the reconstruction uses floating point.

pub mod mdct;
pub mod psy;

use crate::cm::{Apm, Coder, Ctr, Decoder, Encoder, Mixer, Stretch};
use crate::wav;
use mdct::Mdct;
use psy::Psy;

pub const MAGIC: &[u8; 4] = b"MAL2";
pub const VERSION: u8 = 2;
pub const M: usize = 1024;
/// Short transform size and count per block.
pub const MS: usize = 128;
pub const NSHORT: usize = 8;
/// Where the short windows start inside the 2048-sample frame.
const SHORT_START: usize = M / 2 - MS / 2 + (M - NSHORT * MS) / 2; // 448
/// Rounding offset of the quantizer (< 0.5 = small dead zone around zero).
const RND: f64 = 0.38;
const MAXB: usize = 128;

/// Window types.
const LONG: u32 = 0;
const START: u32 = 1;
const SHORT: u32 = 2;
const STOP: u32 = 3;

// ---------------------------------------------------------------- block data

#[derive(Clone)]
struct Block {
    ms: Vec<bool>,
    zero: Vec<Vec<bool>>,
    sf: Vec<Vec<i32>>,
    q: Vec<Vec<i32>>,
}

impl Block {
    fn new(ch: usize, nb: usize, m: usize) -> Self {
        Block { ms: vec![false; nb], zero: vec![vec![true; nb]; ch], sf: vec![vec![0; nb]; ch], q: vec![vec![0; m]; ch] }
    }
}
// ---------------------------------------------------------------- model

const STEPS: usize = 16;

struct Model {
    st: Stretch,
    ms: Vec<Ctr>,
    zero: Vec<Ctr>,
    sf: Vec<Ctr>,
    c1: Vec<Ctr>,
    c2: Vec<Ctr>,
    c3: Vec<Ctr>,
    c4: Vec<Ctr>,
    mixer: Mixer,
    apm: Apm,
    prev: Block,
    prev_sf: Vec<i32>,
}

#[inline]
fn bitlen(v: u64) -> u32 {
    64 - v.leading_zeros()
}

/// Elias-gamma code of v >= 0 with probability-1/2 bits.
fn gamma<C: Coder>(c: &mut C, v: u64) -> u64 {
    let v1 = v + 1;
    let n = bitlen(v1);
    let mut zeros = 0u32;
    loop {
        let b = c.code((zeros + 1 >= n) as u32, 32768);
        if b == 1 || zeros >= 40 {
            break;
        }
        zeros += 1;
    }
    let mut val = 1u64;
    for j in (0..zeros).rev() {
        val = (val << 1) | c.code(((v1 >> j) & 1) as u32, 32768) as u64;
    }
    val - 1
}

impl Model {
    fn new(ch: usize, nb: usize, m: usize) -> Self {
        Model {
            st: Stretch::new(),
            ms: vec![Ctr::default(); MAXB * 2],
            zero: vec![Ctr::default(); 2 * MAXB * 4],
            sf: vec![Ctr::default(); 2 * 8 * 24],
            c1: vec![Ctr::default(); MAXB * 32 * STEPS],
            c2: vec![Ctr::default(); 32 * 16 * STEPS],
            c3: vec![Ctr::default(); 2 * 16 * 16 * STEPS],
            c4: vec![Ctr::default(); MAXB * 32 * STEPS],
            mixer: Mixer::new(5, 2 * STEPS, 2),
            apm: Apm::new(32 * STEPS),
            prev: Block::new(ch, nb, m),
            prev_sf: vec![40; ch],
        }
    }

    #[inline]
    fn direct<C: Coder>(c: &mut C, ctr: &mut Ctr, bit: u32) -> u32 {
        let b = c.code(bit, ctr.p());
        ctr.update(b, 60);
        b
    }

    fn code_mag<C: Coder>(&mut self, c: &mut C, mag: u32, ctx: [usize; 4], slot: usize, a2: usize) -> u32 {
        let mut v = 0u32;
        for step in 0..STEPS {
            if step == STEPS - 1 {
                return v + gamma(c, (mag.saturating_sub(v)) as u64) as u32;
            }
            let i1 = ctx[0] * STEPS + step;
            let i2 = ctx[1] * STEPS + step;
            let i3 = ctx[2] * STEPS + step;
            let i4 = ctx[3] * STEPS + step;
            let ps = [self.c1[i1].p(), self.c2[i2].p(), self.c3[i3].p(), self.c4[i4].p()];
            for (k, &p) in ps.iter().enumerate() {
                self.mixer.set_input(k, self.st.get((p >> 4) as i32));
            }
            self.mixer.set_input(4, 256);
            let pm = self.mixer.mix(slot * STEPS + step);
            let pa = self.apm.refine(self.st.get(pm), a2.min(31) * STEPS + step);
            let p = ((pm + 3 * pa) >> 2).clamp(1, 4095) as u32;
            let bit = c.code((mag > v) as u32, p << 4);
            for (t, i) in [(&mut self.c1, i1), (&mut self.c2, i2), (&mut self.c3, i3), (&mut self.c4, i4)] {
                t[i].update(bit, 255);
            }
            self.mixer.update(bit);
            self.apm.update(bit, 6);
            if bit == 0 {
                return v;
            }
            v += 1;
        }
        v
    }

    /// Code one block. Encoder: `b` is filled. Decoder: `b` is filled in.
    fn code_block<C: Coder>(&mut self, c: &mut C, b: &mut Block, psy: &Psy) {
        let ch = b.q.len();
        let mlen = b.q[0].len();
        let nb = psy.bands.len();
        let mut last_sf = self.prev_sf.clone();
        let mut first_sf: Vec<Option<i32>> = vec![None; ch];
        for (bi, band) in psy.bands.iter().enumerate() {
            if ch == 2 {
                let ctx = bi * 2 + self.prev.ms[bi] as usize;
                b.ms[bi] = Self::direct(c, &mut self.ms[ctx], b.ms[bi] as u32) == 1;
            }
            for s in 0..ch {
                let slot = s.min(1);
                let prev_band_zero = bi == 0 || b.zero[s][bi - 1];
                let zctx = ((slot * MAXB + bi) * 2 + self.prev.zero[s][bi] as usize) * 2 + prev_band_zero as usize;
                let z = Self::direct(c, &mut self.zero[zctx], b.zero[s][bi] as u32) == 1;
                b.zero[s][bi] = z;
                if z {
                    for k in band.start..band.end {
                        b.q[s][k] = 0;
                    }
                    continue;
                }
                // scale factor: delta from the last coded one in this channel
                let d = b.sf[s][bi] - last_sf[s];
                let zz = ((d << 1) ^ (d >> 31)) as u32;
                let bucket = (bi / 8).min(7);
                let mut v = 0u32;
                loop {
                    if v == 23 {
                        v += gamma(c, (zz.saturating_sub(v)) as u64) as u32;
                        break;
                    }
                    let ctr = &mut self.sf[(slot * 8 + bucket) * 24 + v as usize];
                    if Self::direct(c, ctr, (zz > v) as u32) == 0 {
                        break;
                    }
                    v += 1;
                }
                let d = ((v >> 1) as i32) ^ -((v & 1) as i32);
                let sf = last_sf[s] + d;
                b.sf[s][bi] = sf;
                last_sf[s] = sf;
                first_sf[s].get_or_insert(sf);
                // coefficients
                for k in band.start..band.end {
                    let q = &b.q[s];
                    let a1 = if k > 0 { q[k - 1].unsigned_abs() as usize } else { 0 };
                    let a2 = a1 + if k > 1 { q[k - 2].unsigned_abs() as usize } else { 0 };
                    let pq = &self.prev.q[s];
                    let pv = 2 * pq[k].unsigned_abs() as usize
                        + if k > 0 { pq[k - 1].unsigned_abs() as usize } else { 0 }
                        + if k + 1 < mlen { pq[k + 1].unsigned_abs() as usize } else { 0 };
                    let ot = if s == 1 { b.q[0][k].unsigned_abs() as usize } else { 0 };
                    let (a1c, a2c, pvc, otc) = (a1.min(15), a2.min(31), pv.min(31), ot.min(15));
                    let ctx = [
                        bi * 32 + a2c,
                        pvc * 16 + a1c,
                        (slot * 16 + otc) * 16 + a1c,
                        bi * 32 + pvc,
                    ];
                    let mag = b.q[s][k].unsigned_abs();
                    let mag = self.code_mag(c, mag, ctx, slot, a2c);
                    let val = if mag == 0 {
                        0
                    } else {
                        let neg = c.code((b.q[s][k] < 0) as u32, 32768);
                        if neg == 1 { -(mag as i32) } else { mag as i32 }
                    };
                    b.q[s][k] = val;
                }
            }
        }
        for s in 0..ch {
            if let Some(f) = first_sf[s] {
                self.prev_sf[s] = f;
            }
        }
        let _ = nb;
        self.prev = b.clone();
    }
}

// ---------------------------------------------------------------- quantizer

/// Coarsest step 2^(sf/4) keeping the band's noise <= thr. None = zero band.
fn quantize_band(c: &[f64], thr: f64, q: &mut [i32]) -> Option<i32> {
    let e: f64 = c.iter().map(|v| v * v).sum();
    if e <= thr {
        return None;
    }
    let w = c.len() as f64;
    let run = |sf: i32, q: &mut [i32]| -> f64 {
        let step = 2f64.powf(sf as f64 / 4.0);
        let mut noise = 0.0;
        for (o, &v) in q.iter_mut().zip(c) {
            let m = (v.abs() / step + RND).floor();
            let qi = if v < 0.0 { -m } else { m };
            *o = qi as i32;
            let d = v - qi * step;
            noise += d * d;
        }
        noise
    };
    let mut sf = (4.0 * (12.0 * thr / w).sqrt().log2()).round() as i32;
    if run(sf, q) <= thr {
        for _ in 0..16 {
            if run(sf + 1, q) <= thr {
                sf += 1;
            } else {
                break;
            }
        }
    } else {
        for _ in 0..64 {
            sf -= 1;
            if run(sf, q) <= thr {
                break;
            }
        }
    }
    run(sf, q);
    if q.iter().all(|&v| v == 0) { None } else { Some(sf) }
}

// ---------------------------------------------------------------- windows

struct Windows {
    long: Mdct,
    short: Mdct,
    /// Long-transform windows by type (LONG, START, -, STOP).
    w: [Vec<f64>; 4],
}

impl Windows {
    fn new() -> Self {
        let long = Mdct::new(M);
        let short = Mdct::new(MS);
        let wl = long.window().to_vec();
        let ws = short.window().to_vec();
        let n = 2 * M;
        let (a, b) = (SHORT_START, SHORT_START + (NSHORT + 1) * MS); // 448, 1600
        let mut start = vec![0.0; n];
        let mut stop = vec![0.0; n];
        for i in 0..n {
            start[i] = if i < M {
                wl[i]
            } else if i < b - MS {
                1.0
            } else if i < b {
                ws[MS + (i - (b - MS))]
            } else {
                0.0
            };
            stop[i] = if i < a {
                0.0
            } else if i < a + MS {
                ws[i - a]
            } else if i < M {
                1.0
            } else {
                wl[i]
            };
        }
        Windows { long, short, w: [wl.clone(), start, wl, stop] }
    }

    /// Frame of 2M samples -> coefficients (M long, or 8 x 128 short).
    fn forward(&self, kind: u32, x: &[f64], out: &mut [f64]) {
        if kind == SHORT {
            for j in 0..NSHORT {
                let s = SHORT_START + j * MS;
                self.short.forward(&x[s..s + 2 * MS], &mut out[j * MS..(j + 1) * MS]);
            }
        } else {
            self.long.forward_with(x, &self.w[kind as usize], out);
        }
    }

    /// Coefficients -> 2M windowed samples to overlap-add.
    fn inverse(&self, kind: u32, c: &[f64], out: &mut [f64]) {
        if kind == SHORT {
            out.iter_mut().for_each(|v| *v = 0.0);
            let mut y = vec![0.0; 2 * MS];
            for j in 0..NSHORT {
                let s = SHORT_START + j * MS;
                self.short.inverse(&c[j * MS..(j + 1) * MS], &mut y);
                for i in 0..2 * MS {
                    out[s + i] += y[i];
                }
            }
        } else {
            self.long.inverse_with(c, &self.w[kind as usize], out);
        }
    }
}

/// Window type per block from an attack detector on the high-passed mono
/// signal, then start/stop windows around short blocks.
/// Extra safety margin (as a factor on the allowed noise) by frequency:
/// stricter in the bass, a little looser in the treble.
fn tilt(hz: f64) -> f64 {
    let low = 10.0;
    let high = 0.0;
    let db = if hz < 500.0 {
        -low
    } else if hz < 3000.0 {
        -low * (3000.0 - hz) / 2500.0
    } else if hz < 8000.0 {
        high * (hz - 3000.0) / 5000.0
    } else {
        high
    };
    10f64.powf(db / 10.0)
}

fn forward_masking() -> f64 {
    0.8
}

fn temporal_slack() -> f64 {
    1.0
}

fn attack_ratio() -> f64 {
    6.0
}

fn choose_windows(samples: &[i32], ch: usize, frames: usize, nblocks: usize) -> Vec<u32> {
    let seg = MS;
    let nseg = (frames + seg - 1) / seg;
    let mut e = vec![0.0f64; nseg];
    let mut prev = 0.0;
    for t in 0..frames {
        let x: f64 = (0..ch).map(|c| samples[t * ch + c] as f64).sum::<f64>() / ch as f64;
        let d = x - prev;
        prev = x;
        e[t / seg] += d * d;
    }
    let floor = 200.0f64.powi(2) * seg as f64;
    let mut attack = vec![false; nseg];
    for i in 1..nseg {
        let lo = i.saturating_sub(8);
        let avg = e[lo..i].iter().sum::<f64>() / (i - lo) as f64;
        attack[i] = e[i] > floor && e[i] > attack_ratio() * avg;
    }
    let mut short = vec![false; nblocks];
    for (b, sh) in short.iter_mut().enumerate() {
        // the short windows of block b cover samples [(b-1)M + 448, (b-1)M + 1600)
        let s0 = (b * M + SHORT_START) as isize - M as isize;
        let s1 = s0 + ((NSHORT + 1) * MS) as isize;
        let a = (s0.max(0) as usize) / seg;
        let z = ((s1.max(0) as usize) / seg).min(nseg);
        *sh = (a..z).any(|i| attack[i]);
    }
    // a long block between two short ones becomes short too
    for b in 1..nblocks.saturating_sub(1) {
        if short[b - 1] && short[b + 1] {
            short[b] = true;
        }
    }
    (0..nblocks)
        .map(|b| {
            if short[b] {
                SHORT
            } else if b + 1 < nblocks && short[b + 1] {
                START
            } else if b > 0 && short[b - 1] {
                STOP
            } else {
                LONG
            }
        })
        .collect()
}

// ---------------------------------------------------------------- encoder

pub struct Options {
    /// Allowed noise scale in dB (higher = more noise, smaller file).
    pub noise_db: f64,
    /// Frequencies above this are dropped.
    pub lowpass_hz: f64,
}

/// Lowpass used for a target bitrate (kbps), as common MP3/AAC encoders do.
pub fn lowpass_for(kbps: f64) -> f64 {
    if kbps <= 96.0 {
        15500.0
    } else if kbps <= 128.0 {
        17000.0
    } else if kbps <= 192.0 {
        19000.0
    } else {
        20000.0
    }
}

fn pe(e: f64, t: f64, w: f64) -> f64 {
    0.5 * w * (1.0 + e / t).log2()
}

struct Prepared {
    ch: usize,
    rate: u32,
    frames: usize,
    kinds: Vec<u32>,
    /// Coefficients per block per channel (M values; short = 8 x 128).
    coefs: Vec<Vec<Vec<f64>>>,
    /// Masking thresholds per block per channel (bands; short = 8 x bands).
    thr: Vec<Vec<Vec<f64>>>,
}

struct Psys {
    long: Psy,
    short: Psy,
}

fn prepare(original: &[u8]) -> Result<(Prepared, Psys), String> {
    let w = wav::parse(original)?;
    let ch = w.channels as usize;
    if ch > 2 {
        return Err("lossy mode supports mono and stereo only".into());
    }
    let frames = w.samples.len() / ch;
    let win = Windows::new();
    let rate = w.sample_rate.max(8000);
    let psys = Psys { long: Psy::new(M, rate), short: Psy::new(MS, rate) };
    let nblocks = frames.div_ceil(M) + 1;
    let kinds = choose_windows(&w.samples, ch, frames, nblocks);
    let mut coefs = Vec::with_capacity(nblocks);
    let mut thr = Vec::with_capacity(nblocks);
    let mut seg = vec![0.0; 2 * M];
    let nbs = psys.short.bands.len();
    let fwd = forward_masking();
    let slack = temporal_slack();
    // short band holding the centre of each long band, and the width ratio
    let map: Vec<(usize, f64)> = psys
        .long
        .bands
        .iter()
        .map(|lb| {
            let centre = (lb.start + lb.end) / 2 * MS / M;
            let bs = psys.short.bands.iter().position(|sb| centre < sb.end).unwrap_or(nbs - 1);
            let sb = &psys.short.bands[bs];
            (bs, (M / MS) as f64 * (lb.end - lb.start) as f64 / (sb.end - sb.start) as f64)
        })
        .collect();
    let mut carry = vec![vec![0.0f64; nbs]; ch];
    let band_hz = |m: usize, s: usize, e: usize| (s + e) as f64 / 2.0 * rate as f64 / (2 * m) as f64;
    let tilt_l: Vec<f64> = psys.long.bands.iter().map(|b| tilt(band_hz(M, b.start, b.end))).collect();
    let tilt_s: Vec<f64> = psys.short.bands.iter().map(|b| tilt(band_hz(MS, b.start, b.end))).collect();
    let mut xs = vec![0.0; M];
    for (b, &kind) in kinds.iter().enumerate() {
        let mut bc = Vec::with_capacity(ch);
        let mut bt = Vec::with_capacity(ch);
        for c in 0..ch {
            for i in 0..2 * M {
                let t = (b * M + i) as isize - M as isize;
                seg[i] = if t >= 0 && (t as usize) < frames { w.samples[t as usize * ch + c] as f64 } else { 0.0 };
            }
            // short-time thresholds of the block's 8 sub-windows, with
            // forward masking carried over from earlier sub-windows
            win.forward(SHORT, &seg, &mut xs);
            let mut ts = Vec::with_capacity(NSHORT * nbs);
            for j in 0..NSHORT {
                let t = psys.short.analyze(&xs[j * MS..(j + 1) * MS]).1;
                for (k, &v) in t.iter().enumerate() {
                    let v = v * tilt_s[k];
                    let e = v.max(fwd * carry[c][k]);
                    carry[c][k] = e;
                    ts.push(e);
                }
            }
            let mut x = vec![0.0; M];
            if kind == SHORT {
                x.copy_from_slice(&xs);
                bt.push(ts);
            } else {
                win.forward(kind, &seg, &mut x);
                let mut tl = psys.long.analyze(&x).1;
                for (t, &k) in tl.iter_mut().zip(&tilt_l) {
                    *t *= k;
                }
                if slack > 0.0 {
                    for (bi, t) in tl.iter_mut().enumerate() {
                        let (bs, ratio) = map[bi];
                        let quiet = (0..NSHORT).map(|j| ts[j * nbs + bs]).fold(f64::MAX, f64::min);
                        *t = t.min(slack * ratio * quiet);
                    }
                }
                bt.push(tl);
            }
            bc.push(x);
        }
        coefs.push(bc);
        thr.push(bt);
    }
    Ok((Prepared { ch, rate: w.sample_rate, frames, kinds, coefs, thr }, psys))
}

/// Quantize one transform (long, or one short window) into `blk`.
fn quantize_into(blk: &mut Block, psy: &Psy, x: &[&[f64]], t: &[&[f64]], scale: f64, cutoff_hz: f64, rate: u32) {
    let ch = x.len();
    let m = x[0].len();
    let cutoff = (cutoff_hz / (rate as f64 / 2.0) * m as f64) as usize;
    for (bi, band) in psy.bands.iter().enumerate() {
        let r = band.start..band.end;
        let w = (band.end - band.start) as f64;
        blk.ms[bi] = false;
        if band.start >= cutoff {
            for s in 0..ch {
                blk.zero[s][bi] = true;
                blk.q[s][r.clone()].iter_mut().for_each(|v| *v = 0);
            }
            continue;
        }
        let mut sig: Vec<Vec<f64>> = (0..ch).map(|s| x[s][r.clone()].to_vec()).collect();
        let mut th: Vec<f64> = (0..ch).map(|s| t[s][bi] * scale).collect();
        if ch == 2 {
            let mm: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a + b) / 2.0).collect();
            let sd: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a - b) / 2.0).collect();
            let en = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>();
            let tms = th[0].min(th[1]) / 2.0;
            let pe_lr = pe(en(&sig[0]), th[0], w) + pe(en(&sig[1]), th[1], w);
            let pe_ms = pe(en(&mm), tms, w) + pe(en(&sd), tms, w);
            if pe_ms < pe_lr {
                blk.ms[bi] = true;
                sig = vec![mm, sd];
                th = vec![tms, tms];
            }
        }
        for s in 0..ch {
            match quantize_band(&sig[s], th[s], &mut blk.q[s][r.clone()]) {
                Some(sf) => {
                    blk.zero[s][bi] = false;
                    blk.sf[s][bi] = sf;
                }
                None => {
                    blk.zero[s][bi] = true;
                    blk.q[s][r.clone()].iter_mut().for_each(|v| *v = 0);
                }
            }
        }
    }
}

struct Models {
    long: Model,
    short: Model,
    kind: Vec<Ctr>,
    prev_kind: u32,
}

impl Models {
    fn new(ch: usize, psys: &Psys) -> Self {
        Models {
            long: Model::new(ch, psys.long.bands.len(), M),
            short: Model::new(ch, psys.short.bands.len(), MS),
            kind: vec![Ctr::default(); 4 * 3],
            prev_kind: LONG,
        }
    }

    fn code_kind<C: Coder>(&mut self, c: &mut C, kind: u32) -> u32 {
        let base = self.prev_kind as usize * 3;
        let hi = Model::direct(c, &mut self.kind[base], kind >> 1);
        let lo = Model::direct(c, &mut self.kind[base + 1 + hi as usize], kind & 1);
        let k = hi << 1 | lo;
        self.prev_kind = k;
        k
    }
}

fn encode_prepared(p: &Prepared, psys: &Psys, o: &Options) -> Vec<u8> {
    let ch = p.ch;
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&(ch as u16).to_le_bytes());
    out.extend_from_slice(&p.rate.to_le_bytes());
    out.extend_from_slice(&(p.frames as u64).to_le_bytes());
    out.extend_from_slice(&(M as u16).to_le_bytes());
    let scale = 10f64.powf(o.noise_db / 10.0);
    let mut enc = Encoder::new();
    let mut models = Models::new(ch, psys);
    let mut lblk = Block::new(ch, psys.long.bands.len(), M);
    let mut sblk = Block::new(ch, psys.short.bands.len(), MS);
    let nbs = psys.short.bands.len();
    for ((bc, bt), &kind) in p.coefs.iter().zip(&p.thr).zip(&p.kinds) {
        models.code_kind(&mut enc, kind);
        if kind == SHORT {
            for j in 0..NSHORT {
                let x: Vec<&[f64]> = (0..ch).map(|s| &bc[s][j * MS..(j + 1) * MS]).collect();
                let t: Vec<&[f64]> = (0..ch).map(|s| &bt[s][j * nbs..(j + 1) * nbs]).collect();
                quantize_into(&mut sblk, &psys.short, &x, &t, scale, o.lowpass_hz, p.rate);
                models.short.code_block(&mut enc, &mut sblk, &psys.short);
            }
        } else {
            let x: Vec<&[f64]> = (0..ch).map(|s| &bc[s][..]).collect();
            let t: Vec<&[f64]> = (0..ch).map(|s| &bt[s][..]).collect();
            quantize_into(&mut lblk, &psys.long, &x, &t, scale, o.lowpass_hz, p.rate);
            models.long.code_block(&mut enc, &mut lblk, &psys.long);
        }
    }
    out.extend_from_slice(&enc.finish());
    out
}

/// Encode with a fixed noise scale.
pub fn compress(original: &[u8], o: &Options) -> Result<Vec<u8>, String> {
    let (p, psys) = prepare(original)?;
    Ok(encode_prepared(&p, &psys, o))
}

/// Encode at (close to, not above) a target average bitrate in kbps, by
/// searching the noise scale. Returns the file and the noise scale used.
pub fn compress_kbps(original: &[u8], kbps: f64) -> Result<(Vec<u8>, f64), String> {
    let (p, psys) = prepare(original)?;
    let secs = p.frames as f64 / p.rate.max(1) as f64;
    let target = kbps * 1000.0 * secs / 8.0;
    let lowpass_hz = lowpass_for(kbps);
    let (mut lo, mut hi) = (-30.0f64, 40.0f64);
    let mut best: Option<(Vec<u8>, f64)> = None;
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        let f = encode_prepared(&p, &psys, &Options { noise_db: mid, lowpass_hz });
        if (f.len() as f64) <= target {
            hi = mid;
            best = Some((f, mid));
        } else {
            lo = mid;
        }
    }
    best.ok_or_else(|| "target bitrate too low".to_string())
}

/// Window types chosen for a WAV file (for statistics).
pub fn window_stats(original: &[u8]) -> Result<[usize; 4], String> {
    let (p, _) = prepare(original)?;
    let mut n = [0; 4];
    for &k in &p.kinds {
        n[k as usize] += 1;
    }
    Ok(n)
}

// ---------------------------------------------------------------- decoder

fn dequantize(blk: &Block, psy: &Psy, x: &mut [Vec<f64>]) {
    let ch = x.len();
    for s in 0..ch {
        for (bi, band) in psy.bands.iter().enumerate() {
            let step = if blk.zero[s][bi] { 0.0 } else { 2f64.powf(blk.sf[s][bi] as f64 / 4.0) };
            for k in band.start..band.end {
                x[s][k] = blk.q[s][k] as f64 * step;
            }
        }
    }
    if ch == 2 {
        for (bi, band) in psy.bands.iter().enumerate() {
            if blk.ms[bi] {
                for k in band.start..band.end {
                    let (mm, ss) = (x[0][k], x[1][k]);
                    x[0][k] = mm + ss;
                    x[1][k] = mm - ss;
                }
            }
        }
    }
}

/// Header of a .mal file.
#[derive(Clone, Debug)]
pub struct LossyInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u64,
    /// Samples per channel in a coded block.
    pub block: usize,
}

/// Block-by-block decoder (used by `decompress` and the browser player).
pub struct LossyStream<'a> {
    pub info: LossyInfo,
    dec: Decoder<'a>,
    psys: Psys,
    win: Windows,
    models: Models,
    lblk: Block,
    sblk: Block,
    /// Overlap carried from the previous block (M per channel).
    tail: Vec<Vec<f64>>,
    x: Vec<Vec<f64>>,
    xs: Vec<Vec<f64>>,
    y: Vec<f64>,
    block: usize,
    nblocks: usize,
    done_frames: usize,
}

impl<'a> LossyStream<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 21 || &data[0..4] != MAGIC {
            return Err("not a MAL2 file".into());
        }
        if data[4] != VERSION {
            return Err(format!("unsupported version {}", data[4]));
        }
        let ch = u16::from_le_bytes([data[5], data[6]]) as usize;
        let rate = u32::from_le_bytes(data[7..11].try_into().unwrap());
        let frames = u64::from_le_bytes(data[11..19].try_into().unwrap()) as usize;
        let m = u16::from_le_bytes([data[19], data[20]]) as usize;
        if !(1..=2).contains(&ch) || m != M || frames > data.len().saturating_mul(4096) {
            return Err("corrupt header".into());
        }
        let psys = Psys { long: Psy::new(M, rate.max(8000)), short: Psy::new(MS, rate.max(8000)) };
        let models = Models::new(ch, &psys);
        let lblk = Block::new(ch, psys.long.bands.len(), M);
        let sblk = Block::new(ch, psys.short.bands.len(), MS);
        Ok(LossyStream {
            info: LossyInfo { channels: ch as u16, sample_rate: rate, frames: frames as u64, block: M },
            dec: Decoder::new(&data[21..]),
            psys,
            win: Windows::new(),
            models,
            lblk,
            sblk,
            tail: vec![vec![0.0; M]; ch],
            x: vec![vec![0.0; M]; ch],
            xs: vec![vec![0.0; MS]; ch],
            y: vec![0.0; 2 * M],
            block: 0,
            nblocks: frames.div_ceil(M) + 1,
            done_frames: 0,
        })
    }

    /// Bytes of coded data consumed so far.
    pub fn bytes_read(&self) -> usize {
        21 + self.dec.bytes_read()
    }

    /// Decode one block and append the sample frames it completes
    /// (interleaved, rounded to 16 bits) to `out`. The first block completes
    /// none. Returns Ok(false) at the end of the stream.
    pub fn next_block(&mut self, out: &mut Vec<i32>) -> Result<bool, String> {
        if self.block >= self.nblocks {
            return Ok(false);
        }
        let ch = self.info.channels as usize;
        let kind = self.models.code_kind(&mut self.dec, 0);
        if kind == SHORT {
            for j in 0..NSHORT {
                self.models.short.code_block(&mut self.dec, &mut self.sblk, &self.psys.short);
                dequantize(&self.sblk, &self.psys.short, &mut self.xs);
                for s in 0..ch {
                    self.x[s][j * MS..(j + 1) * MS].copy_from_slice(&self.xs[s]);
                }
            }
        } else {
            self.models.long.code_block(&mut self.dec, &mut self.lblk, &self.psys.long);
            dequantize(&self.lblk, &self.psys.long, &mut self.x);
        }
        if self.dec.overrun > 4 {
            return Err("file is truncated".into());
        }
        // Samples [0, M) of this block's output finish block b's region;
        // output sample t sits at position t + M, so block b completes
        // t in [(b-1)M, bM).
        let first = self.block > 0;
        let n = if first { M.min(self.info.frames as usize - self.done_frames) } else { 0 };
        let base = out.len();
        out.resize(base + n * ch, 0);
        for s in 0..ch {
            self.win.inverse(kind, &self.x[s], &mut self.y);
            for i in 0..n {
                let v = (self.tail[s][i] + self.y[i]).round().clamp(-32768.0, 32767.0);
                out[base + i * ch + s] = v as i32;
            }
            self.tail[s].copy_from_slice(&self.y[M..]);
        }
        self.done_frames += n;
        self.block += 1;
        Ok(true)
    }
}

pub fn decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut st = LossyStream::new(data)?;
    let (ch, rate, frames) = (st.info.channels as usize, st.info.sample_rate, st.info.frames as usize);
    let mut out = Vec::with_capacity(44 + frames * ch * 2);
    let data_len = (frames * ch * 2) as u32;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(ch as u16).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * ch as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(ch as u16 * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    let mut buf = Vec::new();
    while st.next_block(&mut buf)? {
        for &v in &buf {
            out.extend_from_slice(&(v as i16).to_le_bytes());
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav16(ch: u16, s: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = s.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut f = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&ch.to_le_bytes());
        f.extend_from_slice(&44100u32.to_le_bytes());
        f.extend_from_slice(&(44100u32 * 2 * ch as u32).to_le_bytes());
        f.extend_from_slice(&(2 * ch).to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        f
    }

    #[test]
    fn decodes_close_to_input() {
        // 1 s of a 440 Hz + 3 kHz tone mix, stereo
        let s: Vec<i16> = (0..44100)
            .flat_map(|i| {
                let t = i as f64 / 44100.0;
                let a = 8000.0 * (2.0 * std::f64::consts::PI * 440.0 * t).sin();
                let b = 3000.0 * (2.0 * std::f64::consts::PI * 3000.0 * t).sin();
                [(a + b) as i16, (a - b) as i16]
            })
            .collect();
        let f = wav16(2, &s);
        let snr = |noise_db: f64| {
            let c = compress(&f, &Options { noise_db, lowpass_hz: 17000.0 }).unwrap();
            let d = decompress(&c).unwrap();
            assert_eq!(d.len(), f.len());
            let got: Vec<i16> = d[44..].chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let (mut sig, mut err) = (0.0, 0.0);
            for (a, b) in s.iter().zip(&got) {
                sig += (*a as f64).powi(2);
                err += (*a as f64 - *b as f64).powi(2);
            }
            (10.0 * (sig / err).log10(), c.len())
        };
        let (fine, fine_size) = snr(-40.0);
        let (normal, normal_size) = snr(0.0);
        eprintln!("fine: {fine:.1} dB {fine_size} B, normal: {normal:.1} dB {normal_size} B");
        assert!(fine > 55.0, "fine {fine:.1} dB");
        assert!(normal > 15.0 && normal_size < fine_size, "normal {normal:.1} dB");
    }

    #[test]
    fn window_switching_reconstructs() {
        let win = Windows::new();
        let kinds = [LONG, START, SHORT, SHORT, STOP, LONG, START, SHORT, STOP, LONG];
        let n = (kinds.len() + 1) * M;
        let sig: Vec<f64> = (0..n).map(|i| ((i * 7919) % 2003) as f64 - 1000.0).collect();
        let mut acc = vec![0.0; n + M];
        let (mut c, mut y) = (vec![0.0; M], vec![0.0; 2 * M]);
        for (b, &k) in kinds.iter().enumerate() {
            win.forward(k, &sig[b * M..b * M + 2 * M], &mut c);
            win.inverse(k, &c, &mut y);
            for i in 0..2 * M {
                acc[b * M + i] += y[i];
            }
        }
        // samples covered by two blocks are exact
        let bad: Vec<usize> = (M..kinds.len() * M).filter(|&i| (acc[i] - sig[i]).abs() > 1e-6).collect();
        if !bad.is_empty() {
            let blocks: std::collections::BTreeSet<usize> = bad.iter().map(|i| i / M).collect();
            let offs: std::collections::BTreeSet<usize> = bad.iter().map(|i| i % M / 64 * 64).collect();
            let e: Vec<String> = bad.iter().filter(|&&i| i < 3 * M).step_by(16).map(|&i| format!("{}:{:.3}", i % M, acc[i] - sig[i])).collect();
            panic!("{} bad samples, in blocks {blocks:?}, offsets {offs:?}\n{}", bad.len(), e.join(" "));
        }
    }

    #[test]
    fn mono_and_short() {
        for n in [0usize, 1, 1000, 3000] {
            let s: Vec<i16> = (0..n).map(|i| ((i * 37) % 2000) as i16 - 1000).collect();
            let f = wav16(1, &s);
            let c = compress(&f, &Options { noise_db: 0.0, lowpass_hz: 17000.0 }).unwrap();
            assert_eq!(decompress(&c).unwrap().len(), f.len());
        }
    }
}
