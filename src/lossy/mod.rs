//! Lossy MATTU audio ("MATTU Audio Lossy", `.mal`), format version 8
//! (MAL3 added noise filling to MAL2, MAL4 high-band replication, MAL5
//! coder contexts, version 6 the speech mode's fill-level predictor, 7 the
//! hiss-aware treble rebuild, 8 two optional pitch tools; files of versions
//! 2 to 7 still decode).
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
//! 5. Noise filling (version 3): a zero band from 6 kHz up, or above the
//!    lowpass, sends its level, and the decoder fills it with noise.
//! 6. High-band replication (version 4): above a split frequency only band
//!    levels are sent; the decoder copies its spectrum from below the split.
//! 7. Window type, flags, scale factors and quantized values are coded with
//!    a context-mixing model and the binary arithmetic coder of `cm.rs`.
//! 8. Speech mode (below 64 kbps, chosen by bitrate): a lower split, coarser
//!    fill levels, fewer short blocks, and (version 6) fill levels predicted
//!    from the band below plus the last block's shape, so the treble
//!    envelope stops eating the budget.
//!
//! The bitstream is integer-only; only the reconstruction uses floating point.

pub mod mdct;
pub mod pitch;
pub mod psy;

use crate::cm::{Apm, Coder, Ctr, Decoder, Encoder, Mixer, Stretch};
use crate::wav;
use mdct::Mdct;
use pitch::{Pf, PfModel, PostFilter};
use psy::Psy;

pub const MAGIC: &[u8; 4] = b"MAL2";
/// Format version written by the encoder. 3 adds noise filling, 4
/// high-band replication, 5 a stronger coder model (more contexts for
/// magnitudes, scale factors and signs), 6 a better fill-level predictor
/// (speech mode), 7 two header bytes that steer the treble rebuild (copy
/// limit, hiss detection), 8 the pitch pre/post-filter (`pitch.rs`); the
/// decoder reads 2 to 8.
pub const VERSION: u8 = 8;
pub const M: usize = 1024;
/// Short transform size and count per block.
pub const MS: usize = 128;
pub const NSHORT: usize = 8;
/// Where the short windows start inside the 2048-sample frame.
const SHORT_START: usize = M / 2 - MS / 2 + (M - NSHORT * MS) / 2; // 448
/// Rounding offset of the quantizer (< 0.5 = small dead zone around zero).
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
    /// Zero band filled with noise (MAL3), at level 2^(nfl/4) RMS per value.
    fill: Vec<Vec<bool>>,
    nfl: Vec<Vec<i32>>,
    /// Noise for zero values inside coded bands: RMS = inner/16 of the step.
    inner: Vec<u32>,
    /// Band above the split rebuilt with noise instead of a copy.
    noisy: Vec<Vec<bool>>,
}

impl Block {
    fn new(ch: usize, nb: usize, m: usize) -> Self {
        Block {
            ms: vec![false; nb],
            zero: vec![vec![true; nb]; ch],
            sf: vec![vec![0; nb]; ch],
            q: vec![vec![0; m]; ch],
            fill: vec![vec![false; nb]; ch],
            nfl: vec![vec![0; nb]; ch],
            inner: vec![0; ch],
            noisy: vec![vec![false; nb]; ch],
        }
    }
}

/// Lowest frequency that gets noise inside coded bands (default; the
/// encoder stores its choice in the header, in units of 250 Hz).
const INNER_HZ: f64 = 2000.0;
/// Bands starting above this are never coded or filled.
const TOP_HZ: f64 = 20000.0;
const INNER_MAX: u32 = 7;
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
    /// Version 5 coder model (else the version 2-4 one).
    v5: bool,
    c5: Vec<Ctr>,
    c6: Vec<Ctr>,
    mixer5: Mixer,
    sfc1: Vec<Ctr>,
    sfc2: Vec<Ctr>,
    sfmix: Mixer,
    signc: Vec<Ctr>,
    apm: Apm,
    prev: Block,
    prev_sf: Vec<i32>,
    /// Noise filling on (version 3 and later).
    nf: bool,
    fillc: Vec<Ctr>,
    nflc: Vec<Ctr>,
    innerc: Vec<Ctr>,
    prev_nfl: Vec<i32>,
    /// Version 6: fill levels predicted from the band below plus the last
    /// block's difference between the two bands.
    v6: bool,
    /// First bin rebuilt from lower bins (0 = none; version 4).
    split: usize,
    noisyc: Vec<Ctr>,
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
            v5: true,
            c5: vec![Ctr::default(); 2 * 24 * 16 * STEPS],
            c6: vec![Ctr::default(); 16 * 8 * 8 * STEPS],
            mixer5: Mixer::with_shift(7, 4 * 2 * STEPS, 1, 11),
            sfc1: vec![Ctr::default(); 2 * 10 * 24],
            sfc2: vec![Ctr::default(); 2 * 9 * 10 * 24],
            sfmix: Mixer::new(4, 2 * 24, 2),
            signc: vec![Ctr::default(); 2 * 3 * 3 * 3 * 2 * 2],
            apm: Apm::new(32 * STEPS),
            prev: Block::new(ch, nb, m),
            prev_sf: vec![40; ch],
            nf: true,
            fillc: vec![Ctr::default(); 2 * MAXB * 2],
            nflc: vec![Ctr::default(); 3 * 2 * 8 * 24],
            innerc: vec![Ctr::default(); 2 * 8 * 8],
            prev_nfl: vec![20; ch],
            v6: true,
            split: 0,
            noisyc: vec![Ctr::default(); 2 * MAXB * 2],
        }
    }

    /// Signed value as a zigzag unary code with a gamma escape, contexts
    /// `ctrs[base + v]` for v < 23.
    fn code_delta<C: Coder>(c: &mut C, ctrs: &mut [Ctr], base: usize, d: i32) -> i32 {
        let zz = ((d << 1) ^ (d >> 31)) as u32;
        let mut v = 0u32;
        loop {
            if v == 23 {
                v += gamma(c, (zz.saturating_sub(v)) as u64) as u32;
                break;
            }
            if Self::direct(c, &mut ctrs[base + v as usize], (zz > v) as u32) == 0 {
                break;
            }
            v += 1;
        }
        ((v >> 1) as i32) ^ -((v & 1) as i32)
    }

    #[inline]
    fn direct<C: Coder>(c: &mut C, ctr: &mut Ctr, bit: u32) -> u32 {
        let b = c.code(bit, ctr.p());
        ctr.update(b, 60);
        b
    }

    /// Magnitude as unary steps with a gamma escape. ctx[0..4] are the
    /// version 2-4 contexts; version 5 adds ctx[4..6] and picks the mixer
    /// weights by `msel` (the previous value, up to 3) too.
    fn code_mag<C: Coder>(&mut self, c: &mut C, mag: u32, ctx: [usize; 6], slot: usize, a2: usize, msel: usize) -> u32 {
        let n = if self.v5 { 6 } else { 4 };
        let mut v = 0u32;
        for step in 0..STEPS {
            if step == STEPS - 1 {
                return v + gamma(c, (mag.saturating_sub(v)) as u64) as u32;
            }
            let idx: [usize; 6] = std::array::from_fn(|j| ctx[j] * STEPS + step);
            let mut ps = [0u32; 6];
            for (j, t) in [&self.c1, &self.c2, &self.c3, &self.c4, &self.c5, &self.c6].into_iter().take(n).enumerate() {
                ps[j] = t[idx[j]].p();
            }
            let mixer = if self.v5 { &mut self.mixer5 } else { &mut self.mixer };
            for (k, &p) in ps.iter().take(n).enumerate() {
                mixer.set_input(k, self.st.get((p >> 4) as i32));
            }
            mixer.set_input(n, 256);
            let pm = if self.v5 { mixer.mix((msel * 2 + slot) * STEPS + step) } else { mixer.mix(slot * STEPS + step) };
            let pa = self.apm.refine(self.st.get(pm), a2.min(31) * STEPS + step);
            let p = ((pm + 3 * pa) >> 2).clamp(1, 4095) as u32;
            let bit = c.code((mag > v) as u32, p << 4);
            for (j, t) in [&mut self.c1, &mut self.c2, &mut self.c3, &mut self.c4, &mut self.c5, &mut self.c6]
                .into_iter()
                .take(n)
                .enumerate()
            {
                t[idx[j]].update(bit, 255);
            }
            mixer.update(bit);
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
        let mut last_band: Vec<Option<usize>> = vec![None; ch];
        let mut last_d = vec![0i32; ch];
        let mut first_sf: Vec<Option<i32>> = vec![None; ch];
        let mut last_nfl = self.prev_nfl.clone();
        let mut first_nfl: Vec<Option<i32>> = vec![None; ch];
        let mut last_fill: Vec<Option<usize>> = vec![None; ch];
        if self.nf {
            c.cat(7);
            for s in 0..ch {
                // 3-bit binary tree, context: channel slot and previous value
                let base = (s.min(1) * 8 + self.prev.inner[s] as usize) * 8;
                let mut node = 1usize;
                for j in (0..3).rev() {
                    let bit = Self::direct(c, &mut self.innerc[base + node], (b.inner[s] >> j) & 1);
                    node = node * 2 + bit as usize;
                }
                b.inner[s] = (node - 8) as u32;
            }
        }
        for (bi, band) in psy.bands.iter().enumerate() {
            if ch == 2 {
                c.cat(1);
                let ctx = bi * 2 + self.prev.ms[bi] as usize;
                b.ms[bi] = Self::direct(c, &mut self.ms[ctx], b.ms[bi] as u32) == 1;
            }
            for s in 0..ch {
                let slot = s.min(1);
                let prev_band_zero = bi == 0 || b.zero[s][bi - 1];
                let zctx = ((slot * MAXB + bi) * 2 + self.prev.zero[s][bi] as usize) * 2 + prev_band_zero as usize;
                c.cat(2);
                let z = Self::direct(c, &mut self.zero[zctx], b.zero[s][bi] as u32) == 1;
                b.zero[s][bi] = z;
                if z {
                    for k in band.start..band.end {
                        b.q[s][k] = 0;
                    }
                    if self.nf {
                        c.cat(6);
                        let fctx = ((slot * MAXB + bi) * 2) + self.prev.fill[s][bi] as usize;
                        let f = Self::direct(c, &mut self.fillc[fctx], b.fill[s][bi] as u32) == 1;
                        b.fill[s][bi] = f;
                        if f {
                            // level: delta from this band's level in the last
                            // block if it was filled, else from the last level
                            // (version 6 first: the band below now, plus how
                            // the two bands differed in the last block)
                            let (pred, kind) = match last_fill[s] {
                                Some(lb) if self.v6 && self.prev.fill[s][bi] && self.prev.fill[s][lb] => {
                                    (last_nfl[s] + self.prev.nfl[s][bi] - self.prev.nfl[s][lb], 2)
                                }
                                _ if self.prev.fill[s][bi] => (self.prev.nfl[s][bi], 1),
                                _ => (last_nfl[s], 0),
                            };
                            let base = ((kind * 2 + slot) * 8 + (bi / 8).min(7)) * 24;
                            let d = Self::code_delta(c, &mut self.nflc, base, b.nfl[s][bi] - pred);
                            let l = pred + d;
                            b.nfl[s][bi] = l;
                            last_nfl[s] = l;
                            last_fill[s] = Some(bi);
                            first_nfl[s].get_or_insert(l);
                            if self.split > 0 && band.start >= self.split {
                                let nctx = (slot * MAXB + bi) * 2 + self.prev.noisy[s][bi] as usize;
                                b.noisy[s][bi] = Self::direct(c, &mut self.noisyc[nctx], b.noisy[s][bi] as u32) == 1;
                            }
                        }
                    } else {
                        b.fill[s][bi] = false;
                    }
                    continue;
                }
                b.fill[s][bi] = false;
                // scale factor: delta from the last coded one in this channel
                c.cat(3);
                let d = b.sf[s][bi] - last_sf[s];
                let zz = ((d << 1) ^ (d >> 31)) as u32;
                let bucket = (bi / 8).min(7);
                // version 5 evidence: how the step moved between the same two
                // bands in the last block, and the last step change here
                let pd = match last_band[s] {
                    Some(li) if !self.prev.zero[s][bi] && !self.prev.zero[s][li] => {
                        (self.prev.sf[s][bi] - self.prev.sf[s][li]).clamp(-4, 4) + 5
                    }
                    _ => 0,
                } as usize;
                let ld = (last_d[s].clamp(-4, 4) + 4) as usize;
                let mut v = 0u32;
                loop {
                    if v == 23 {
                        v += gamma(c, (zz.saturating_sub(v)) as u64) as u32;
                        break;
                    }
                    let i0 = (slot * 8 + bucket) * 24 + v as usize;
                    let bit = if self.v5 {
                        let i1 = (slot * 10 + pd) * 24 + v as usize;
                        let i2 = ((slot * 9 + ld) * 10 + pd) * 24 + v as usize;
                        let ps = [self.sf[i0].p(), self.sfc1[i1].p(), self.sfc2[i2].p()];
                        for (k, &p) in ps.iter().enumerate() {
                            self.sfmix.set_input(k, self.st.get((p >> 4) as i32));
                        }
                        self.sfmix.set_input(3, 256);
                        let pm = self.sfmix.mix(slot * 24 + v as usize);
                        let bit = c.code((zz > v) as u32, (pm.clamp(1, 4095) as u32) << 4);
                        self.sf[i0].update(bit, 60);
                        self.sfc1[i1].update(bit, 60);
                        self.sfc2[i2].update(bit, 60);
                        self.sfmix.update(bit);
                        bit
                    } else {
                        Self::direct(c, &mut self.sf[i0], (zz > v) as u32)
                    };
                    if bit == 0 {
                        break;
                    }
                    v += 1;
                }
                let d = ((v >> 1) as i32) ^ -((v & 1) as i32);
                let sf = last_sf[s] + d;
                b.sf[s][bi] = sf;
                last_sf[s] = sf;
                last_band[s] = Some(bi);
                last_d[s] = d;
                first_sf[s].get_or_insert(sf);
                // coefficients. Version 5: the last block's values at this band,
                // rescaled to this block's step (quarter-log2 units)
                let rescale = if self.prev.zero[s][bi] { None } else { Some(self.prev.sf[s][bi] - b.sf[s][bi]) };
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
                    // expected magnitude from the last block: pv/4 x 2^(rescale/4),
                    // as a class 2..23 of half-octaves (0 = no data, 1 = zero)
                    let ec = match rescale {
                        None => 0,
                        Some(_) if pv == 0 => 1,
                        Some(r) => {
                            let l = 4.0 * (pv as f64 / 4.0).log2() + r as f64;
                            ((l / 2.0).round() as i32 + 8).clamp(2, 23) as usize
                        }
                    };
                    let ctx = [
                        bi * 32 + a2c,
                        pvc * 16 + a1c,
                        (slot * 16 + otc) * 16 + a1c,
                        bi * 32 + pvc,
                        (slot * 24 + ec) * 16 + a1c,
                        (a1c * 8 + (a2 - a1).min(7)) * 8 + (pq[k].unsigned_abs() as usize).min(7),
                    ];
                    let mag = b.q[s][k].unsigned_abs();
                    c.cat(4);
                    let mag = self.code_mag(c, mag, ctx, slot, a2c, a1.min(3));
                    let val = if mag == 0 {
                        0
                    } else {
                        c.cat(5);
                        let neg_bit = (b.q[s][k] < 0) as u32;
                        let neg = if self.v5 {
                            // signs: last block's at this bin, the previous bin's,
                            // and the other channel's (the strongest)
                            let sg = |v: i32| (v.signum() + 1) as usize;
                            let ps = sg(self.prev.q[s][k]);
                            let ls = if k > band.start { sg(b.q[s][k - 1]) } else { 1 };
                            let os = if s == 1 { sg(b.q[0][k]) } else { 1 };
                            let sctx = ((((slot * 3 + ps) * 3 + ls) * 3 + os) * 2 + b.ms[bi] as usize) * 2 + (k & 1);
                            Self::direct(c, &mut self.signc[sctx], neg_bit)
                        } else {
                            c.code(neg_bit, 32768)
                        };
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
            if let Some(f) = first_nfl[s] {
                self.prev_nfl[s] = f;
            }
        }
        let _ = nb;
        self.prev = b.clone();
    }
}

// ---------------------------------------------------------------- quantizer

/// Coarsest step 2^(sf/4) keeping the band's noise <= thr. None = zero band.
fn quantize_band(c: &[f64], thr: f64, q: &mut [i32], rnd: f64) -> Option<i32> {
    let e: f64 = c.iter().map(|v| v * v).sum();
    if e <= thr {
        return None;
    }
    let w = c.len() as f64;
    let run = |sf: i32, q: &mut [i32]| -> f64 {
        let step = 2f64.powf(sf as f64 / 4.0);
        let mut noise = 0.0;
        for (o, &v) in q.iter_mut().zip(c) {
            let m = (v.abs() / step + rnd).floor();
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
    let low = tune().tilt_low;
    let high = tune().tilt_high;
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
    tune().fwd
}

fn temporal_slack() -> f64 {
    1.0
}

fn choose_windows(samples: &[i32], ch: usize, frames: usize, nblocks: usize, attack_ratio: f64) -> Vec<u32> {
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
        attack[i] = e[i] > floor && e[i] > attack_ratio * avg;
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

#[derive(Clone, Copy)]
pub struct Options {
    /// Allowed noise scale in dB (higher = more noise, smaller file).
    pub noise_db: f64,
    /// Frequencies above this are dropped.
    pub lowpass_hz: f64,
    /// Fill level step in quarter-log2 units (1 = finest; coarser saves
    /// bits at low rates).
    pub nfl_step: f64,
    /// Energy jump that switches to short blocks (6 = default; higher means
    /// fewer short blocks, which cost a lot of side information).
    pub attack: f64,
    /// Version 7 treble rebuild: copy from below the split only up to this
    /// frequency, noise above (0 = copy everywhere).
    pub copy_top_hz: f64,
    /// Version 7 hiss detection: a block whose sent treble is this many dB
    /// (per bin) above the decoded spectrum just below the split is a hiss
    /// ("f", "s", "sh", "ch"), and its treble is rebuilt as noise. NaN = off.
    pub hiss_db: f64,
    /// Version 8 pitch tool: 0 = off, 1 = pitch pre/post-filter, 2 =
    /// harmonic fill noise (see pitch.rs and harmonic_fill).
    pub pitch: u8,
    /// Noise-fill zero bands from this frequency up (6 kHz for music; a
    /// lower value fills holes in a voice's presence range).
    pub nf_hz: f64,
}

impl Options {
    /// Default settings for a noise scale and lowpass.
    pub fn new(noise_db: f64, lowpass_hz: f64) -> Self {
        Options { noise_db, lowpass_hz, nfl_step: 1.0, attack: 6.0, copy_top_hz: 0.0, hiss_db: f64::NAN, pitch: 0, nf_hz: 6000.0 }
    }

    /// Settings for a target bitrate (speech mode below 64 kbps).
    pub fn for_kbps(noise_db: f64, kbps: f64) -> Self {
        let lowpass_hz = if tune().copy { split_for(kbps) } else { lowpass_for(kbps) };
        let (nfl_step, attack) = low_rate_for(kbps);
        // below 40 kbps nothing is copied: the voice's harmonics are coded up
        // to the split and the rest is noise. Copied MDCT harmonics do not sit
        // on the voice's own and wobble from block to block (heard as a
        // vibration on the voice); see tools/rough_meter.py ("harm")
        let copy_top_hz = if kbps < 40.0 { lowpass_hz } else if kbps < 56.0 { 2.0 * lowpass_hz } else { 0.0 };
        let hiss_db = if kbps < 56.0 { -6.0 } else { f64::NAN };
        // below 40 kbps: fill the hole under the coded band with noise, and
        // give the fill noise the voice's harmonic pattern (pitch tool 2).
        // Chosen by ear (listening test 2026-12-17: most focused and clean);
        // the meters scored it level with the plain version
        let (pitch, nf_hz) = if kbps < 40.0 { (2, 2000.0) } else { (0, 6000.0) };
        Options { noise_db, lowpass_hz, nfl_step, attack, copy_top_hz, hiss_db, pitch, nf_hz }
    }
}

/// Low-rate (speech) settings for a target bitrate: fill level step and
/// attack ratio. Below 64 kbps the side information (treble envelope,
/// short-block levels) costs too much of the budget: tuned on data/podset.
pub fn low_rate_for(kbps: f64) -> (f64, f64) {
    if kbps <= 20.0 {
        (4.0, 20.0)
    } else if kbps <= 28.0 {
        (3.0, 20.0)
    } else if kbps <= 40.0 {
        (2.0, 12.0)
    } else if kbps <= 56.0 {
        (1.0, 12.0)
    } else {
        (1.0, 6.0)
    }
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

/// Split frequency for a target bitrate (version 4): bands above it are
/// rebuilt from lower ones, not coded. Tuned with tools/eval_set.py --match.
pub fn split_for(kbps: f64) -> f64 {
    // Below 64 kbps (speech, podcasts) a lower split leaves more bits for the
    // core band: tuned on data/podset (tools/fetch_podset.py).
    let pts = [(16.0, 3000.0), (24.0, 4500.0), (32.0, 4500.0), (48.0, 6250.0), (64.0, 7500.0), (80.0, 9000.0), (96.0, 10000.0), (128.0, 11500.0), (192.0, 15000.0), (256.0, 17000.0)];
    let hz = if kbps <= pts[0].0 {
        pts[0].1
    } else if kbps >= pts[pts.len() - 1].0 {
        pts[pts.len() - 1].1
    } else {
        let i = pts.windows(2).position(|w| kbps <= w[1].0).unwrap();
        let ((k0, h0), (k1, h1)) = (pts[i], pts[i + 1]);
        h0 + (h1 - h0) * (kbps - k0) / (k1 - k0)
    };
    (hz / 250.0).round() * 250.0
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
    /// Pitch filter per segment of M samples (None = off; version 8).
    pf: Option<Vec<Pf>>,
    /// 1: time-domain pre/post-filter (pf per output segment); 2: harmonic
    /// shaping of the decoder's fill noise (pf per block, centred on it).
    pf_mode: u8,
}

struct Psys {
    long: Psy,
    short: Psy,
}

fn prepare(original: &[u8], attack: f64, pitch_mode: u8) -> Result<(Prepared, Psys), String> {
    let attack = if tune().attack > 0.0 { tune().attack } else { attack };
    let pf_mode = if tune().pf >= 0.0 { if tune().pf != 0.0 { tune().pf_mode as u8 } else { 0 } } else { pitch_mode };
    let pitch_on = pf_mode != 0;
    let w = wav::parse(original)?;
    let ch = w.channels as usize;
    if ch > 2 {
        return Err("lossy mode supports mono and stereo only".into());
    }
    let frames = w.samples.len() / ch;
    let win = Windows::new();
    let rate = w.sample_rate.max(8000);
    let mut psys = Psys { long: Psy::new(M, rate), short: Psy::new(MS, rate) };
    for p in [&mut psys.long, &mut psys.short] {
        p.tone_off = tune().tone_off;
        p.noise_off = tune().noise_off;
    }
    let nblocks = frames.div_ceil(M) + 1;
    let kinds = choose_windows(&w.samples, ch, frames, nblocks, attack);
    // version 8: pitch per segment from the mono mix, then the pre-filtered
    // channels the transform codes (thresholds stay the original's)
    let prefiltered = pitch_on && pf_mode == 1;
    let (pf, filtered): (Option<Vec<Pf>>, Vec<Vec<f64>>) = if pitch_on && pf_mode == 2 {
        // one pitch per block, centred on its window: block b's window
        // [(b-1)M, (b+1)M) is centred on sample bM
        let mut mono = vec![0.0; M / 2];
        mono.extend((0..frames).map(|i| (0..ch).map(|c| w.samples[i * ch + c] as f64).sum::<f64>() / ch as f64));
        (Some(pitch::analyze(&mono, M, nblocks, tune().pf_corr, tune().pf_str)), Vec::new())
    } else if prefiltered {
        let mono: Vec<f64> = (0..frames).map(|i| (0..ch).map(|c| w.samples[i * ch + c] as f64).sum::<f64>() / ch as f64).collect();
        let pf = pitch::analyze(&mono, M / pitch::SUB, nblocks * pitch::SUB, tune().pf_corr, tune().pf_str);
        let f = (0..ch)
            .map(|c| {
                let x: Vec<f64> = (0..frames).map(|i| w.samples[i * ch + c] as f64).collect();
                pitch::prefilter(&x, M / pitch::SUB, &pf)
            })
            .collect();
        (Some(pf), f)
    } else {
        (None, Vec::new())
    };
    let mut segp = vec![0.0; 2 * M];
    let mut xsp = vec![0.0; M];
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
                let inside = t >= 0 && (t as usize) < frames;
                seg[i] = if inside { w.samples[t as usize * ch + c] as f64 } else { 0.0 };
                if prefiltered {
                    segp[i] = if inside { filtered[c][t as usize] } else { 0.0 };
                }
            }
            // pre-filtered blocks carry less signal at the harmonics; the
            // post-filter raises the noise by up to 1/(1-g^2) on average,
            // so the allowed noise shrinks to match
            let tscale = match pf.as_ref().filter(|_| prefiltered) {
                Some(v) => {
                    // the block's window covers segments (b-1)*SUB .. (b+1)*SUB
                    let a = b.saturating_sub(1) * pitch::SUB;
                    let g = v.iter().skip(a).take(2 * pitch::SUB).map(|p| p.gain()).fold(0.0, f64::max);
                    (1.0 - g * g).powf(tune().pf_thr)
                }
                None => 1.0,
            };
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
                if prefiltered {
                    win.forward(SHORT, &segp, &mut xsp);
                    x.copy_from_slice(&xsp);
                } else {
                    x.copy_from_slice(&xs);
                }
                bt.push(ts.iter().map(|v| v * tscale).collect());
            } else {
                win.forward(kind, &seg, &mut x);
                let mut tl = psys.long.analyze(&x).1;
                for (t, &k) in tl.iter_mut().zip(&tilt_l) {
                    *t *= k * tscale;
                }
                if prefiltered {
                    win.forward(kind, &segp, &mut x);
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
    Ok((Prepared { ch, rate: w.sample_rate, frames, kinds, coefs, thr, pf, pf_mode }, psys))
}

/// Encoder tuning knobs. Defaults are the tuned values; `MAL_TUNE`
/// (e.g. "nf_gain=0.8,inner_gain=1") overrides them for experiments.
#[derive(Clone, Copy)]
struct Tune {
    /// Energy factor for noise in zero bands.
    nf_gain: f64,
    /// Amplitude factor for noise inside coded bands.
    inner_gain: f64,
    /// Zero a noise-like band (and fill it) when its energy is below
    /// pns * threshold (1 = only bands the ear would not hear anyway).
    pns: f64,
    /// Fill zero bands above the coding cutoff, up to TOP_HZ.
    air: bool,
    /// Zero bands below this frequency stay silent (tonal bass and mids
    /// do not sound like noise). 0 = Options::nf_hz.
    nf_hz: f64,
    /// Noise inside coded bands from this frequency up (multiple of 250).
    inner_hz: f64,
    /// Rebuild bands above the cutoff from lower bins (version 4) instead
    /// of filling them with noise.
    copy: bool,
    /// Override of the coding cutoff (= split) in Hz; 0 = by bitrate.
    split: f64,
    /// Rebuild a high band with noise when its flatness is closer to
    /// noise's than to its copy source's (0 = always copy).
    nmode: f64,
    /// Quantizer rounding offset (0.5 = nearest; lower = more zeros).
    rnd: f64,
    /// Extra safety margin in dB below 500 Hz (fading out by 3 kHz), and
    /// the change above 8 kHz (positive = more noise allowed).
    tilt_low: f64,
    tilt_high: f64,
    /// Forward masking carried between short sub-windows.
    fwd: f64,
    /// M/S is chosen when its estimated cost is below ms_bias x L/R's.
    ms_bias: f64,
    /// Masking offsets of the psychoacoustic model in dB: tones mask
    /// (tone_off + Bark) below their level, noise noise_off below.
    tone_off: f64,
    noise_off: f64,
    /// Low-rate experiments: bandwidth cap in Hz (0 = TOP_HZ), fill level
    /// step (quarter-log2 units), and keeping a band's fill level from the
    /// last block while it moved by at most `nfl_hold`.
    top: f64,
    nfl_step: f64,
    nfl_hold: f64,
    /// Energy jump that switches to short blocks.
    attack: f64,
    /// Overrides of Options::copy_top_hz (>= 0) and hiss_db (finite;
    /// 999 = off).
    copy_top: f64,
    hiss: f64,
    /// Pitch filter: override on/off (negative = auto), the correlation
    /// below which it is off, the gain per unit correlation, and the
    /// exponent of the threshold correction (1 - g^2)^pf_thr.
    pf: f64,
    pf_corr: f64,
    pf_str: f64,
    pf_thr: f64,
    /// 1 = pre/post-filter, 2 = harmonic fill noise.
    pf_mode: f64,
}

fn tune() -> Tune {
    static T: std::sync::OnceLock<Tune> = std::sync::OnceLock::new();
    *T.get_or_init(read_tune)
}

fn read_tune() -> Tune {
    let mut t = Tune { nf_gain: 1.0, inner_gain: 0.0, pns: 1.0, air: true, nf_hz: 0.0, inner_hz: INNER_HZ, copy: true, split: 0.0, nmode: 0.0,
        rnd: 0.38, tilt_low: 15.0, tilt_high: 3.0, fwd: 0.8, ms_bias: 1.0,
        tone_off: 11.0, noise_off: 8.0, top: 0.0, nfl_step: 0.0, nfl_hold: 0.0, attack: 0.0, copy_top: -1.0, hiss: f64::NAN, pf: -1.0, pf_corr: 0.4, pf_str: 0.8, pf_thr: 1.0, pf_mode: 2.0 };
    if let Ok(v) = std::env::var("MAL_TUNE") {
        for kv in v.split(',') {
            let mut it = kv.splitn(2, '=');
            let (k, v) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
            let x: f64 = v.parse().unwrap_or(f64::NAN);
            match k {
                "nf_gain" => t.nf_gain = x,
                "inner_gain" => t.inner_gain = x,
                "pns" => t.pns = x,
                "air" => t.air = x != 0.0,
                "nf_hz" => t.nf_hz = x,
                "copy" => t.copy = x != 0.0,
                "split" => t.split = x,
                "nmode" => t.nmode = x,
                "rnd" => t.rnd = x,
                "tilt_low" => t.tilt_low = x,
                "tilt_high" => t.tilt_high = x,
                "fwd" => t.fwd = x,
                "ms_bias" => t.ms_bias = x,
                "tone_off" => t.tone_off = x,
                "noise_off" => t.noise_off = x,
                "top" => t.top = x,
                "nfl_step" => t.nfl_step = x,
                "nfl_hold" => t.nfl_hold = x,
                "attack" => t.attack = x,
                "copy_top" => t.copy_top = x,
                "hiss" => t.hiss = x,
                "pf" => t.pf = x,
                "pf_corr" => t.pf_corr = x,
                "pf_str" => t.pf_str = x,
                "pf_thr" => t.pf_thr = x,
                "pf_mode" => t.pf_mode = x,
                "inner_hz" => t.inner_hz = (x / 250.0).round().clamp(0.0, 255.0) * 250.0,
                _ => {}
            }
        }
    }
    t
}

/// Spectral flatness of Gaussian noise in dB (E[ln x^2] - ln E[x^2]).
const NOISE_FLATNESS_DB: f64 = -5.5;

/// Spectral flatness in dB: about -5.5 for noise, very negative for tones.
fn flatness_db(v: &[f64]) -> f64 {
    let mean = v.iter().map(|x| x * x).sum::<f64>() / v.len().max(1) as f64;
    if mean <= 0.0 {
        return NOISE_FLATNESS_DB;
    }
    let eps = mean * 1e-6;
    let lg = v.iter().map(|x| (x * x + eps).ln()).sum::<f64>() / v.len() as f64;
    10.0 / std::f64::consts::LN_10 * (lg - mean.ln())
}

/// Noise level index for a band of `w` values with energy `e`.
fn nf_level(e: f64, w: f64, step: f64) -> i32 {
    let st = step.max(1.0);
    ((4.0 * (e / w).sqrt().max(1e-6).log2() / st).round() * st).clamp(-40.0, 200.0) as i32
}

/// Keep a band's fill level from the last block when it barely moved
/// (encoder only: the coded delta is then 0).
fn hold_fill(blk: &mut Block, prev: &Block, hold: f64) {
    if hold <= 0.0 {
        return;
    }
    for s in 0..blk.fill.len() {
        for bi in 0..blk.fill[s].len() {
            if blk.fill[s][bi] && prev.fill[s][bi] && ((blk.nfl[s][bi] - prev.nfl[s][bi]).abs() as f64) <= hold {
                blk.nfl[s][bi] = prev.nfl[s][bi];
            }
        }
    }
}

/// Quantize one transform (long, or one short window) into `blk`.
#[allow(clippy::too_many_arguments)]
fn quantize_into(blk: &mut Block, psy: &Psy, x: &[&[f64]], t: &[&[f64]], scale: f64, cutoff_hz: f64, rate: u32, tn: &Tune) {
    let ch = x.len();
    let m = x[0].len();
    let bin = |hz: f64| (hz / (rate as f64 / 2.0) * m as f64) as usize;
    let cutoff = bin(cutoff_hz);
    let top = bin(if tn.top > 0.0 { tn.top } else { TOP_HZ }.min(rate as f64 / 2.0));
    let inner_bin = bin(tn.inner_hz);
    let nf_bin = bin(tn.nf_hz);
    let en = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>();
    // zeroed-coefficient energy relative to the step, for the inner level
    let mut inner_sum = vec![0.0f64; ch];
    let mut inner_n = vec![0usize; ch];
    for (bi, band) in psy.bands.iter().enumerate() {
        let r = band.start..band.end;
        let w = (band.end - band.start) as f64;
        blk.ms[bi] = false;
        for s in 0..ch {
            blk.fill[s][bi] = false;
        }
        let mut sig: Vec<Vec<f64>> = (0..ch).map(|s| x[s][r.clone()].to_vec()).collect();
        if band.start >= cutoff {
            // not coded: rebuilt at the band's energy (copied from below in
            // version 4, else noise), or nothing. Copies are made in L/R.
            if ch == 2 && !tn.copy {
                let mm: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a + b) / 2.0).collect();
                let sd: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a - b) / 2.0).collect();
                // keep the channels' correlation: M/S when they are alike
                if en(&sd) < 0.5 * en(&mm) {
                    blk.ms[bi] = true;
                    sig = vec![mm, sd];
                }
            }
            for s in 0..ch {
                blk.zero[s][bi] = true;
                blk.q[s][r.clone()].iter_mut().for_each(|v| *v = 0);
                let e = en(&sig[s]) * tn.nf_gain;
                if tn.air && band.start < top && e > band.ath * 0.25 {
                    blk.fill[s][bi] = true;
                    blk.nfl[s][bi] = nf_level(e, w, tn.nfl_step);
                    blk.noisy[s][bi] = false;
                    if tn.copy && tn.nmode > 0.0 {
                        // the decoder copies its own decoded spectrum; the
                        // original's is a close enough stand-in here
                        blk.noisy[s][bi] = match copy_source(band.start, band.end, cutoff) {
                            None => true,
                            Some(a) => {
                                let ft = flatness_db(&sig[s]);
                                let fs = flatness_db(&x[s][a..a + (band.end - band.start)]);
                                (ft - NOISE_FLATNESS_DB).abs() * tn.nmode < (ft - fs).abs()
                            }
                        };
                    }
                }
            }
            continue;
        }
        let mut th: Vec<f64> = (0..ch).map(|s| t[s][bi] * scale).collect();
        if ch == 2 {
            let mm: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a + b) / 2.0).collect();
            let sd: Vec<f64> = sig[0].iter().zip(&sig[1]).map(|(a, b)| (a - b) / 2.0).collect();
            let tms = th[0].min(th[1]) / 2.0;
            let (e0, e1, em, es) = (en(&sig[0]), en(&sig[1]), en(&mm), en(&sd));
            let pe_lr = pe(e0, th[0], w) + pe(e1, th[1], w);
            let pe_ms = pe(em, tms, w) + pe(es, tms, w);
            let silent = e0 <= th[0] * tn.pns && e1 <= th[1] * tn.pns;
            if if silent { es < 0.5 * em } else { pe_ms < pe_lr * tn.ms_bias } {
                blk.ms[bi] = true;
                sig = vec![mm, sd];
                th = vec![tms, tms];
            }
        }
        for s in 0..ch {
            let e = en(&sig[s]);
            let res = if e <= th[s] * tn.pns { None } else { quantize_band(&sig[s], th[s], &mut blk.q[s][r.clone()], tn.rnd) };
            match res {
                Some(sf) => {
                    blk.zero[s][bi] = false;
                    blk.sf[s][bi] = sf;
                    if band.start >= inner_bin {
                        let step = 2f64.powf(sf as f64 / 4.0);
                        for (k, &v) in r.clone().zip(&sig[s]) {
                            if blk.q[s][k] == 0 {
                                inner_sum[s] += (v / step).powi(2);
                                inner_n[s] += 1;
                            }
                        }
                    }
                }
                None => {
                    blk.zero[s][bi] = true;
                    blk.q[s][r.clone()].iter_mut().for_each(|v| *v = 0);
                    let e = e * tn.nf_gain;
                    if band.start >= nf_bin && e > band.ath * 0.25 {
                        blk.fill[s][bi] = true;
                        blk.nfl[s][bi] = nf_level(e, w, tn.nfl_step);
                    }
                }
            }
        }
    }
    for s in 0..ch {
        blk.inner[s] = if inner_n[s] == 0 {
            0
        } else {
            let rms = (inner_sum[s] / inner_n[s] as f64).sqrt() * tn.inner_gain;
            ((rms * 16.0).round() as u32).min(INNER_MAX)
        };
    }
}

struct Models {
    long: Model,
    short: Model,
    /// Version 8 pitch filter parameters, one set per coded block.
    pf: Option<PfModel>,
    kind: Vec<Ctr>,
    prev_kind: u32,
}

impl Models {
    fn new(ch: usize, psys: &Psys) -> Self {
        Models {
            long: Model::new(ch, psys.long.bands.len(), M),
            short: Model::new(ch, psys.short.bands.len(), MS),
            pf: None,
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
    let mut enc = Encoder::new();
    let mut out = encode_with(&mut enc, p, psys, o);
    out.extend_from_slice(&enc.finish());
    out
}

/// Bit accounting: ideal cost of every coded decision, by category.
pub const STAT_NAMES: [&str; 8] = ["window", "ms", "zero", "scale", "magnitude", "sign", "fill", "other"];

#[derive(Default)]
struct Stat {
    cost: [f64; 8],
    cat: usize,
}

impl Coder for Stat {
    fn code(&mut self, bit: u32, p16: u32) -> u32 {
        let p = p16.clamp(1, 65535) as f64 / 65536.0;
        self.cost[self.cat] -= if bit != 0 { p.log2() } else { (1.0 - p).log2() };
        bit
    }
    fn cat(&mut self, c: usize) {
        self.cat = c;
    }
}

/// Bytes each part of the bitstream costs for a WAV file at a fixed noise
/// scale (for tuning the coder; see examples/bits.rs).
pub fn bit_stats(original: &[u8], o: &Options) -> Result<[f64; 8], String> {
    let (p, psys) = prepare(original, o.attack, o.pitch)?;
    let mut st = Stat::default();
    encode_with(&mut st, &p, &psys, o);
    Ok(st.cost.map(|b| b / 8.0))
}

/// Header bytes; the coded data goes into `enc`.
fn encode_with<C: Coder>(enc: &mut C, p: &Prepared, psys: &Psys, o: &Options) -> Vec<u8> {
    let ch = p.ch;
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&(ch as u16).to_le_bytes());
    out.extend_from_slice(&p.rate.to_le_bytes());
    out.extend_from_slice(&(p.frames as u64).to_le_bytes());
    out.extend_from_slice(&(M as u16).to_le_bytes());
    let scale = 10f64.powf(o.noise_db / 10.0);
    let mut tn = tune();
    if tn.nfl_step <= 0.0 {
        tn.nfl_step = o.nfl_step;
    }
    if tn.nf_hz <= 0.0 {
        tn.nf_hz = o.nf_hz;
    }
    out.push((tn.inner_hz / 250.0) as u8);
    let cutoff_hz = if tn.split > 0.0 { tn.split } else { o.lowpass_hz };
    let cutoff_hz = (cutoff_hz / 250.0).round().clamp(1.0, 255.0) * 250.0;
    out.push(if tn.copy { (cutoff_hz / 250.0) as u8 } else { 0 });
    let copy_top = if tn.copy_top >= 0.0 { tn.copy_top } else { o.copy_top_hz };
    out.push((copy_top / 250.0).round().clamp(0.0, 255.0) as u8);
    let hiss = if tn.hiss.is_finite() { tn.hiss } else { o.hiss_db };
    out.push(if hiss.is_finite() && hiss < 120.0 { (hiss.round() + 128.0).clamp(1.0, 255.0) as u8 } else { 0 });
    out.push(if p.pf.is_some() { p.pf_mode } else { 0 });
    let mut models = Models::new(ch, psys);
    // same bin arithmetic as the decoder (rates under 8 kHz count as 8 kHz)
    let rate = p.rate.max(8000);
    if tn.copy {
        let bin = |m: usize| (cutoff_hz / (rate as f64 / 2.0) * m as f64) as usize;
        models.long.split = bin(M);
        models.short.split = bin(MS);
    }
    let mut lblk = Block::new(ch, psys.long.bands.len(), M);
    let mut sblk = Block::new(ch, psys.short.bands.len(), MS);
    let nbs = psys.short.bands.len();
    if p.pf.is_some() {
        models.pf = Some(PfModel::default());
    }
    for (b, ((bc, bt), &kind)) in p.coefs.iter().zip(&p.thr).zip(&p.kinds).enumerate() {
        enc.cat(0);
        models.code_kind(enc, kind);
        if let (Some(m), Some(pf)) = (models.pf.as_mut(), p.pf.as_ref()) {
            enc.cat(7);
            if p.pf_mode == 2 {
                // the pitch of this block's own window
                let mut f = pf.get(b).copied().unwrap_or_default();
                m.code(enc, &mut f);
            } else {
                // block b completes output segments (b-1)*SUB .. b*SUB
                for j in 0..pitch::SUB {
                    let mut f = if b > 0 { pf.get((b - 1) * pitch::SUB + j).copied().unwrap_or_default() } else { Pf::default() };
                    m.code(enc, &mut f);
                }
            }
        }
        if kind == SHORT {
            for j in 0..NSHORT {
                let x: Vec<&[f64]> = (0..ch).map(|s| &bc[s][j * MS..(j + 1) * MS]).collect();
                let t: Vec<&[f64]> = (0..ch).map(|s| &bt[s][j * nbs..(j + 1) * nbs]).collect();
                quantize_into(&mut sblk, &psys.short, &x, &t, scale, cutoff_hz, rate, &tn);
                hold_fill(&mut sblk, &models.short.prev, tn.nfl_hold);
                models.short.code_block(enc, &mut sblk, &psys.short);
            }
        } else {
            let x: Vec<&[f64]> = (0..ch).map(|s| &bc[s][..]).collect();
            let t: Vec<&[f64]> = (0..ch).map(|s| &bt[s][..]).collect();
            quantize_into(&mut lblk, &psys.long, &x, &t, scale, cutoff_hz, rate, &tn);
            hold_fill(&mut lblk, &models.long.prev, tn.nfl_hold);
            models.long.code_block(enc, &mut lblk, &psys.long);
        }
    }
    out
}

/// Encode with a fixed noise scale.
pub fn compress(original: &[u8], o: &Options) -> Result<Vec<u8>, String> {
    let (p, psys) = prepare(original, o.attack, o.pitch)?;
    Ok(encode_prepared(&p, &psys, o))
}

/// Encode at (close to, not above) a target average bitrate in kbps, by
/// searching the noise scale. Returns the file and the noise scale used.
pub fn compress_kbps(original: &[u8], kbps: f64) -> Result<(Vec<u8>, f64), String> {
    let base = Options::for_kbps(0.0, kbps);
    let (p, psys) = prepare(original, base.attack, base.pitch)?;
    let secs = p.frames as f64 / p.rate.max(1) as f64;
    let target = kbps * 1000.0 * secs / 8.0;
    let (mut lo, mut hi) = (-30.0f64, 40.0f64);
    let mut best: Option<(Vec<u8>, f64)> = None;
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        let f = encode_prepared(&p, &psys, &Options { noise_db: mid, ..base });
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
    let (p, _) = prepare(original, 6.0, 0)?;
    let mut n = [0; 4];
    for &k in &p.kinds {
        n[k as usize] += 1;
    }
    Ok(n)
}

// ---------------------------------------------------------------- decoder

/// Deterministic noise for the decoder (xorshift32): the same file always
/// decodes to the same samples, in the CLI and in the browser.
struct Noise(u32);

impl Noise {
    /// Uniform value with unit RMS.
    #[inline]
    fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f64 / u32::MAX as f64 * 2.0 - 1.0) * 3f64.sqrt()
    }
}

/// Source bins for rebuilding band [a, b) above the split bin: the decoded
/// spectrum shifted down by whole patches of D = split/4 bins (at least a
/// band), so the source lies just below the split, as in HE-AAC's spectral
/// band replication. Patches of split/2 and split/3 measured slightly worse.
fn copy_source(a: usize, b: usize, split: usize) -> Option<usize> {
    let d = (split / 4).max(b - a).max(1);
    let lag = (b.saturating_sub(split)).div_ceil(d).max(1) * d;
    a.checked_sub(lag)
}

/// How the decoder rebuilds bands above the split (versions 4 and 7).
#[derive(Clone, Copy)]
struct Rebuild {
    /// First bin not coded (0 = no replication: noise filling only).
    split: usize,
    /// Copy only below this bin, noise above (0 = no limit).
    copy_top: usize,
    /// Hiss detection threshold in dB (None = off).
    hiss_db: Option<f64>,
}

fn dequantize(blk: &Block, psy: &Psy, x: &mut [Vec<f64>], noise: &mut Noise, inner_bin: usize, rb: Rebuild) {
    let split = rb.split;
    let ch = x.len();
    for s in 0..ch {
        let inner = blk.inner[s] as f64 / 16.0;
        for (bi, band) in psy.bands.iter().enumerate() {
            if blk.zero[s][bi] {
                let copy = split > 0 && band.start >= split;
                let lvl = if blk.fill[s][bi] && !copy { 2f64.powf(blk.nfl[s][bi] as f64 / 4.0) } else { 0.0 };
                for k in band.start..band.end {
                    x[s][k] = if lvl > 0.0 { lvl * noise.next() } else { 0.0 };
                }
                continue;
            }
            let step = 2f64.powf(blk.sf[s][bi] as f64 / 4.0);
            let fill = if band.start >= inner_bin { inner * step } else { 0.0 };
            for k in band.start..band.end {
                let q = blk.q[s][k];
                x[s][k] = if q == 0 && fill > 0.0 { fill * noise.next() } else { q as f64 * step };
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
    if split == 0 {
        return;
    }
    // high bands: copy the decoded (L/R) spectrum from below the split,
    // scaled to the band's sent energy; noise when there is nothing to copy
    for s in 0..ch {
        // version 7: a block whose treble outweighs (per bin) the decoded
        // octave below the split is a hiss; copies of the band below would
        // make it buzz, so it gets noise
        let hiss = rb.hiss_db.is_some_and(|db| {
            let (mut eh, mut nh) = (0.0, 0usize);
            for (bi, band) in psy.bands.iter().enumerate() {
                if band.start >= split && blk.zero[s][bi] && blk.fill[s][bi] {
                    let w = band.end - band.start;
                    eh += w as f64 * 2f64.powf(blk.nfl[s][bi] as f64 / 2.0);
                    nh += w;
                }
            }
            let lo = &x[s][split / 2..split];
            let el = lo.iter().map(|v| v * v).sum::<f64>() / lo.len().max(1) as f64;
            nh > 0 && eh / nh as f64 > el * 10f64.powf(db / 10.0)
        });
        for (bi, band) in psy.bands.iter().enumerate() {
            if band.start < split || !blk.zero[s][bi] || !blk.fill[s][bi] {
                continue;
            }
            let noisy = blk.noisy[s][bi] || hiss || (rb.copy_top > 0 && band.start >= rb.copy_top);
            let src = if noisy { None } else { copy_source(band.start, band.end, split) };
            let w = band.end - band.start;
            let target = w as f64 * 2f64.powf(blk.nfl[s][bi] as f64 / 2.0);
            let es = src.map_or(0.0, |a| x[s][a..a + w].iter().map(|v| v * v).sum::<f64>());
            if es > target * 1e-6 {
                let g = (target / es).sqrt();
                let a = src.unwrap();
                for i in 0..w {
                    x[s][band.start + i] = x[s][a + i] * g;
                }
            } else {
                let g = (target / w as f64).sqrt();
                for k in band.start..band.end {
                    x[s][k] = g * noise.next();
                }
            }
        }
    }
}

/// Version 8, mode 2: give the fill noise of a long block the voice's
/// harmonic pattern. Each noise-filled band is multiplied by the magnitude
/// of the comb 1 + g e^(-i 2 pi f T) (peaks on the harmonics of period T),
/// then brought back to its sent energy.
fn harmonic_fill(blk: &Block, psy: &Psy, x: &mut [Vec<f64>], pf: Pf) {
    if pf.q == 0 {
        return;
    }
    let g = (pf.gain() * HARMONIC_DEPTH).min(0.95);
    let m = x[0].len();
    let shape: Vec<f64> = (0..m)
        .map(|k| {
            let phi = std::f64::consts::PI * (k as f64 + 0.5) * pf.t as f64 / m as f64;
            (1.0 + g * g + 2.0 * g * phi.cos()).sqrt()
        })
        .collect();
    for (s, xs) in x.iter_mut().enumerate() {
        for (bi, band) in psy.bands.iter().enumerate() {
            if !blk.zero[s][bi] || !blk.fill[s][bi] {
                continue;
            }
            let v = &mut xs[band.start..band.end];
            let e0: f64 = v.iter().map(|a| a * a).sum();
            for (i, a) in v.iter_mut().enumerate() {
                *a *= shape[band.start + i];
            }
            let e1: f64 = v.iter().map(|a| a * a).sum();
            if e1 > 0.0 {
                let r = (e0 / e1).sqrt();
                v.iter_mut().for_each(|a| *a *= r);
            }
        }
    }
}

/// Comb depth of the harmonic fill per unit of coded gain (part of the
/// format: the decoder uses it).
const HARMONIC_DEPTH: f64 = 1.4;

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
    noise: Noise,
    /// Header bytes before the coded data.
    head: usize,
    inner_long: usize,
    inner_short: usize,
    /// First bin rebuilt from lower bins (0 = none), long and short blocks.
    rb_long: Rebuild,
    rb_short: Rebuild,
    /// Version 8 pitch post-filter, one per channel.
    post: Vec<PostFilter>,
    seg: Vec<f64>,
    pf_mode: u8,
}

impl<'a> LossyStream<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 21 || &data[0..4] != MAGIC {
            return Err("not a MAL2 file".into());
        }
        let version = data[4];
        if !(2..=VERSION).contains(&version) {
            return Err(format!("unsupported version {version}"));
        }
        let ch = u16::from_le_bytes([data[5], data[6]]) as usize;
        let rate = u32::from_le_bytes(data[7..11].try_into().unwrap());
        let frames = u64::from_le_bytes(data[11..19].try_into().unwrap()) as usize;
        let m = u16::from_le_bytes([data[19], data[20]]) as usize;
        if !(1..=2).contains(&ch) || m != M || frames > data.len().saturating_mul(4096) {
            return Err("corrupt header".into());
        }
        let psys = Psys { long: Psy::new(M, rate.max(8000)), short: Psy::new(MS, rate.max(8000)) };
        let mut models = Models::new(ch, &psys);
        models.long.nf = version >= 3;
        models.short.nf = version >= 3;
        let (head, inner_hz, split_hz) = match version {
            2 => (21, 0.0, 0.0),
            3 if data.len() >= 22 => (22, data[21] as f64 * 250.0, 0.0),
            4..=6 if data.len() >= 23 => (23, data[21] as f64 * 250.0, data[22] as f64 * 250.0),
            7 if data.len() >= 25 => (25, data[21] as f64 * 250.0, data[22] as f64 * 250.0),
            _ if data.len() >= 26 => (26, data[21] as f64 * 250.0, data[22] as f64 * 250.0),
            _ => return Err("corrupt header".into()),
        };
        let (copy_top_hz, hiss_db) = if version >= 7 {
            (data[23] as f64 * 250.0, if data[24] == 0 { None } else { Some(data[24] as f64 - 128.0) })
        } else {
            (0.0, None)
        };
        let pf_mode = if version >= 8 { data[25] } else { 0 };
        if pf_mode != 0 {
            models.pf = Some(PfModel::default());
        }
        let top_bin = |m: usize| (copy_top_hz / (rate.max(8000) as f64 / 2.0) * m as f64) as usize;
        let split_bin = |m: usize| (split_hz / (rate.max(8000) as f64 / 2.0) * m as f64) as usize;
        let inner_bin = |m: usize| (inner_hz / (rate.max(8000) as f64 / 2.0) * m as f64) as usize;
        models.long.split = split_bin(M);
        models.short.split = split_bin(MS);
        models.long.v5 = version >= 5;
        models.short.v5 = version >= 5;
        models.long.v6 = version >= 6;
        models.short.v6 = version >= 6;
        let lblk = Block::new(ch, psys.long.bands.len(), M);
        let sblk = Block::new(ch, psys.short.bands.len(), MS);
        Ok(LossyStream {
            info: LossyInfo { channels: ch as u16, sample_rate: rate, frames: frames as u64, block: M },
            dec: Decoder::new(&data[head..]),
            head,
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
            noise: Noise(0x9E37_79B9),
            inner_long: inner_bin(M),
            inner_short: inner_bin(MS),
            rb_long: Rebuild { split: split_bin(M), copy_top: top_bin(M), hiss_db },
            rb_short: Rebuild { split: split_bin(MS), copy_top: top_bin(MS), hiss_db },
            post: (0..ch).map(|_| PostFilter::default()).collect(),
            seg: vec![0.0; M],
            pf_mode,
        })
    }

    /// Bytes of coded data consumed so far.
    pub fn bytes_read(&self) -> usize {
        self.head + self.dec.bytes_read()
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
        let mut pf = [Pf::default(); pitch::SUB];
        if let Some(m) = self.models.pf.as_mut() {
            let n = if self.pf_mode == 2 { 1 } else { pitch::SUB };
            for f in pf.iter_mut().take(n) {
                m.code(&mut self.dec, f);
            }
        }
        if kind == SHORT {
            for j in 0..NSHORT {
                self.models.short.code_block(&mut self.dec, &mut self.sblk, &self.psys.short);
                dequantize(&self.sblk, &self.psys.short, &mut self.xs, &mut self.noise, self.inner_short, self.rb_short);
                for s in 0..ch {
                    self.x[s][j * MS..(j + 1) * MS].copy_from_slice(&self.xs[s]);
                }
            }
        } else {
            self.models.long.code_block(&mut self.dec, &mut self.lblk, &self.psys.long);
            dequantize(&self.lblk, &self.psys.long, &mut self.x, &mut self.noise, self.inner_long, self.rb_long);
            if self.pf_mode == 2 {
                harmonic_fill(&self.lblk, &self.psys.long, &mut self.x, pf[0]);
            }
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
                self.seg[i] = self.tail[s][i] + self.y[i];
            }
            if self.pf_mode == 1 {
                let l = M / pitch::SUB;
                for (j, f) in pf.iter().enumerate() {
                    let (a, e) = ((j * l).min(n), ((j + 1) * l).min(n));
                    self.post[s].run(&mut self.seg[a..e], *f);
                }
            }
            for i in 0..n {
                out[base + i * ch + s] = self.seg[i].round().clamp(-32768.0, 32767.0) as i32;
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
            let c = compress(&f, &Options::new(noise_db, 17000.0)).unwrap();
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
        // music rates leave the version 7 rebuild rules off
        let (c, _) = compress_kbps(&f, 128.0).unwrap();
        assert_eq!((c[23], c[24]), (0, 0));
        let (fine, fine_size) = snr(-40.0);
        let (normal, normal_size) = snr(0.0);
        eprintln!("fine: {fine:.1} dB {fine_size} B, normal: {normal:.1} dB {normal_size} B");
        assert!(fine > 55.0, "fine {fine:.1} dB");
        assert!(normal > 15.0 && normal_size < fine_size, "normal {normal:.1} dB");
    }

    #[test]
    fn speech_mode_low_rate() {
        // 3 s of a speech-like mono signal: 120 Hz voice with two formants,
        // syllables at 4 Hz, and a hiss burst every half second
        let mut rng = Noise(12345);
        let s: Vec<i16> = (0..3 * 44100)
            .map(|i| {
                let t = i as f64 / 44100.0;
                let syl = (std::f64::consts::PI * 4.0 * t).sin().abs();
                let mut v = 0.0;
                for h in 1..60 {
                    let f = 120.0 * h as f64;
                    let g = (-((f - 700.0) / 300.0).powi(2)).exp() + 0.5 * (-((f - 2200.0) / 500.0).powi(2)).exp() + 0.02;
                    v += g * (2.0 * std::f64::consts::PI * f * t).sin();
                }
                let hiss = if (t * 2.0).fract() < 0.1 { 1500.0 * rng.next() } else { 0.0 };
                (2500.0 * syl * v + hiss).clamp(-32000.0, 32000.0) as i16
            })
            .collect();
        let f = wav16(1, &s);
        // coarser fill levels and fewer short blocks cut the side information
        let fine = compress(&f, &Options::new(10.0, 2000.0)).unwrap().len();
        let coarse = compress(&f, &Options { nfl_step: 4.0, attack: 20.0, ..Options::new(10.0, 2000.0) }).unwrap().len();
        eprintln!("side info: {fine} B -> {coarse} B");
        assert!(coarse < fine);
        let (c, _) = compress_kbps(&f, 16.0).unwrap();
        assert_eq!(c[4], VERSION);
        // speech mode: copy limit and hiss detection on (header bytes 23-24)
        assert!(c[23] > 0 && c[24] > 0, "copy_top {} hiss {}", c[23], c[24]);
        assert_eq!(c[25], 2, "harmonic fill noise on in speech mode");
        assert!(c.len() as f64 <= 16.0 * 1000.0 * 3.0 / 8.0);
        let d = decompress(&c).unwrap();
        assert_eq!(d.len(), f.len());
        let got: Vec<f64> = d[44..].chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64).collect();
        let e = |v: &mut dyn Iterator<Item = f64>| v.map(|x| x * x).sum::<f64>();
        let ratio = e(&mut got.iter().copied()) / e(&mut s.iter().map(|&x| x as f64));
        eprintln!("16 kbps: {} B, energy ratio {ratio:.2}", c.len());
        assert!((0.6..1.4).contains(&ratio), "energy ratio {ratio:.2}");
    }

    #[test]
    fn pitch_tools_round_trip() {
        // voiced 150 Hz pulse train with a little noise, 2 s mono, at a low
        // rate: both version 8 pitch tools must decode to the right length,
        // keep the energy, and stay close to the plain encode
        let mut rng = Noise(777);
        let s: Vec<i16> = (0..2 * 44100)
            .map(|i| {
                let ph = (i as f64 * 150.0 / 44100.0).fract();
                (6000.0 * (-ph * 25.0).exp() + 300.0 * rng.next()) as i16
            })
            .collect();
        let f = wav16(1, &s);
        let e = |v: &[i16]| v.iter().map(|&x| (x as f64).powi(2)).sum::<f64>();
        let decode = |pitch: u8, nf_hz: f64| {
            let o = Options { pitch, nf_hz, ..Options::for_kbps(12.0, 24.0) };
            let c = compress(&f, &o).unwrap();
            assert_eq!(c[25], pitch);
            let d = decompress(&c).unwrap();
            assert_eq!(d.len(), f.len());
            let got: Vec<i16> = d[44..].chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let err: f64 = s.iter().zip(&got).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
            (e(&got) / e(&s), 10.0 * (e(&s) / err).log10(), c.len())
        };
        for (pitch, nf) in [(0, 6000.0), (1, 2000.0), (2, 2000.0)] {
            let (ratio, snr, size) = decode(pitch, nf);
            eprintln!("pitch tool {pitch}: {size} B, energy ratio {ratio:.2}, SNR {snr:.1} dB");
            assert!((0.7..1.3).contains(&ratio), "tool {pitch}: energy ratio {ratio:.2}");
            assert!(snr > 3.0, "tool {pitch}: SNR {snr:.1} dB");
        }
    }

    #[test]
    fn noise_fill_keeps_treble_energy() {
        // white noise at a coarse setting: most high bands become noise-filled
        // instead of empty, so the energy above 8 kHz must survive
        let mut x = 12345u32;
        let s: Vec<i16> = (0..2 * 44100)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                ((x >> 16) as i32 - 32768) as i16 / 8
            })
            .collect();
        let f = wav16(2, &s);
        let c = compress(&f, &Options::new(15.0, 12000.0)).unwrap();
        assert_eq!(c[4], VERSION);
        assert_eq!(c[22], (12000 / 250) as u8, "split frequency in the header");
        let d = decompress(&c).unwrap();
        let got: Vec<f64> = d[44..].chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64).collect();
        let orig: Vec<f64> = s.iter().map(|&v| v as f64).collect();
        // energy at 8-18 kHz of the left channel, by MDCT
        let mdct = Mdct::new(M);
        let (k0, k1) = (8000 * M / 22050, 18000 * M / 22050);
        let hp = |v: &[f64]| {
            let left: Vec<f64> = v.iter().step_by(2).copied().collect();
            let mut out = vec![0.0; M];
            let mut e = 0.0;
            for blk in left.windows(2 * M).step_by(M) {
                mdct.forward(blk, &mut out);
                e += out[k0..k1].iter().map(|c| c * c).sum::<f64>();
            }
            e
        };
        let ratio = hp(&got) / hp(&orig);
        eprintln!("high-band energy kept: {ratio:.2}");
        assert!(ratio > 0.6 && ratio < 1.4, "ratio {ratio:.2}");
        // the same file decodes to the same samples every time
        assert_eq!(decompress(&c).unwrap(), d);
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
            let c = compress(&f, &Options::new(0.0, 17000.0)).unwrap();
            assert_eq!(decompress(&c).unwrap().len(), f.len());
        }
    }
}
