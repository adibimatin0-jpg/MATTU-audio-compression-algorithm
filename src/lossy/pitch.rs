//! Pitch pre-filter and post-filter (format version 8), as in Opus's CELT
//! layer.
//!
//! The encoder runs the input through a comb filter tuned to the pitch
//! period T of each segment of M samples:
//!
//!   x'[n] = x[n] - g * (t0 x[n-T] + t1 (x[n-T-1] + x[n-T+1]))
//!
//! which flattens the harmonic peaks of a voice (or any pitched sound), so
//! the transform codes less. The decoder runs the exact inverse on its
//! output:
//!
//!   y[n] = x'[n] + g * (t0 y[n-T] + t1 (y[n-T-1] + y[n-T+1]))
//!
//! This rebuilds the harmonics and also shapes the coding noise like the
//! voice: louder on its harmonics, where the voice masks it, and quieter in
//! the gaps between them, where it would be heard as roughness or hiss.
//! Parameters change at segment boundaries with a short crossfade of both
//! filters, so the post-filter stays the exact inverse of the pre-filter.

use crate::cm::{Coder, Ctr};

/// Shortest and longest pitch period in samples (about 44 Hz to 550 Hz at
/// 44.1 kHz: voices; a shorter period mostly finds a formant's ringing).
pub const T_MIN: usize = 80;
pub const T_MAX: usize = 1000;
/// Filter settings per coded block of M samples (one every M/SUB samples,
/// 5.8 ms at 44.1 kHz: a voice's pitch glides, and the 20th harmonic moves
/// a whole harmonic spacing for a 5% pitch change).
pub const SUB: usize = 1;
/// Crossfade length at the start of each segment.
const OV: usize = 128;
/// Filter taps: the centre and its two neighbours (sum 1, a gentle lowpass
/// so the comb fades out in the treble, where harmonics are less exact).
const TAPS: [f64; 2] = [0.4638671875, 0.2680664062];

/// Pitch filter of one segment: period and gain index (q = 0: off).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pf {
    pub t: usize,
    pub q: u8,
}

/// Number of gain steps; gain = q * GAIN_STEP.
pub const GAIN_Q: u8 = 8;
pub const GAIN_STEP: f64 = 0.09375;

impl Pf {
    pub fn gain(&self) -> f64 {
        self.q as f64 * GAIN_STEP
    }
}

fn fade(i: usize) -> f64 {
    let s = (std::f64::consts::FRAC_PI_2 * (i as f64 + 0.5) / OV as f64).sin();
    s * s
}

#[inline]
fn comb(h: &[f64], n: usize, t: usize) -> f64 {
    // h[n - t], h[n - t - 1], h[n - t + 1]; values before the start are 0
    let at = |k: isize| if k >= 0 { h[k as usize] } else { 0.0 };
    let c = n as isize - t as isize;
    TAPS[0] * at(c) + TAPS[1] * (at(c - 1) + at(c + 1))
}

/// Weighted comb term at sample `n` of a segment that starts at `start`,
/// crossfading from `prev` to `cur` over the first OV samples.
#[inline]
fn term(h: &[f64], n: usize, start: usize, prev: Pf, cur: Pf) -> f64 {
    let i = n - start;
    let new = if cur.q > 0 { cur.gain() * comb(h, n, cur.t) } else { 0.0 };
    if i >= OV || prev == cur {
        return new;
    }
    let old = if prev.q > 0 { prev.gain() * comb(h, n, prev.t) } else { 0.0 };
    let w = fade(i);
    (1.0 - w) * old + w * new
}

/// Encoder: pre-filter a whole channel, segment by segment.
pub fn prefilter(x: &[f64], m: usize, pf: &[Pf]) -> Vec<f64> {
    let mut out = vec![0.0; x.len()];
    let mut prev = Pf::default();
    for (s, &cur) in pf.iter().enumerate() {
        let start = s * m;
        if start >= x.len() {
            break;
        }
        for n in start..(start + m).min(x.len()) {
            out[n] = x[n] - term(x, n, start, prev, cur);
        }
        prev = cur;
    }
    out
}

/// Decoder: post-filter state of one channel.
pub struct PostFilter {
    /// The last HIST output samples, then the segment being filtered.
    h: Vec<f64>,
    prev: Pf,
}

const HIST: usize = T_MAX + 2;

impl Default for PostFilter {
    fn default() -> Self {
        PostFilter { h: vec![0.0; HIST], prev: Pf::default() }
    }
}

impl PostFilter {
    /// Filter one segment in place (the decoder's output before rounding).
    pub fn run(&mut self, seg: &mut [f64], cur: Pf) {
        if cur.q == 0 && self.prev.q == 0 {
            self.h.drain(..seg.len().min(HIST));
            self.h.extend_from_slice(&seg[seg.len().saturating_sub(HIST)..]);
            self.h.drain(..self.h.len() - HIST);
            self.prev = cur;
            return;
        }
        let start = self.h.len();
        for &v in seg.iter() {
            let n = self.h.len();
            let y = v + term(&self.h, n, start, self.prev, cur);
            self.h.push(y);
        }
        seg.copy_from_slice(&self.h[start..]);
        self.h.drain(..self.h.len() - HIST);
        self.prev = cur;
    }
}

/// Pitch analysis of a mono signal: one Pf per segment of m samples.
/// `min_corr` is the normalized correlation below which the filter is off;
/// `strength` scales the gain from the correlation.
pub fn analyze(x: &[f64], m: usize, nseg: usize, min_corr: f64, strength: f64) -> Vec<Pf> {
    // pre-emphasis first: a voice is dominated by its lowest frequencies,
    // and a smooth signal correlates with itself at any short lag; the
    // difference signal only correlates at the real pitch period
    let x: Vec<f64> = (0..x.len()).map(|n| x[n] - if n > 0 { 0.9 * x[n - 1] } else { 0.0 }).collect();
    let x = &x[..];
    // coarse search on a 2x decimated signal, then refine at full rate
    let d: Vec<f64> = x.chunks(2).map(|c| c.iter().sum::<f64>() / c.len() as f64).collect();
    let corr = |sig: &[f64], a: usize, b: usize, t: usize| -> f64 {
        let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
        for n in a.max(t)..b.min(sig.len()) {
            let (p, q) = (sig[n], sig[n - t]);
            xy += p * q;
            xx += p * p;
            yy += q * q;
        }
        if xx * yy > 0.0 { xy / (xx * yy).sqrt() } else { 0.0 }
    };
    let mut out = Vec::with_capacity(nseg);
    let mut last = Pf::default();
    for s in 0..nseg {
        let (a, b) = (s * m, ((s + 1) * m).min(x.len()));
        if b <= a + T_MIN || a < T_MAX / 2 {
            out.push(Pf::default());
            continue;
        }
        let energy: f64 = x[a..b].iter().map(|v| v * v).sum::<f64>() / (b - a) as f64;
        if energy < 100.0 {
            // silence (RMS under 10 of 32768): nothing to filter
            out.push(Pf::default());
            last = Pf::default();
            continue;
        }
        let (da, db) = (a / 2, b / 2);
        let mut rc: Vec<(f64, usize)> = (T_MIN / 2..=T_MAX / 2).map(|t| (corr(&d, da, db, t), t * 2)).collect();
        rc.sort_by(|p, q| q.0.total_cmp(&p.0));
        // refine the best few coarse candidates at full rate
        let mut best = (f64::MIN, 0usize);
        for &(_, t0) in rc.iter().take(4) {
            for t in t0.saturating_sub(2).max(T_MIN)..=(t0 + 2).min(T_MAX) {
                let r = corr(x, a, b, t);
                if r > best.0 {
                    best = (r, t);
                }
            }
        }
        // prefer the shortest period that explains almost as well (a period
        // of 2T or 3T also correlates for a voice with period T)
        for k in [3usize, 2] {
            let t0 = best.1 / k;
            if t0 < T_MIN {
                continue;
            }
            let mut sub = (f64::MIN, 0usize);
            for t in t0.saturating_sub(2).max(T_MIN)..=(t0 + 2).min(T_MAX) {
                let r = corr(x, a, b, t);
                if r > sub.0 {
                    sub = (r, t);
                }
            }
            if sub.0 > 0.85 * best.0 {
                best = sub;
                break;
            }
        }
        // keep the last period when it is nearly as good (cheaper, steadier)
        if last.q > 0 && last.t != best.1 {
            let r = corr(x, a, b, last.t);
            if r > 0.97 * best.0 {
                best = (r, last.t);
            }
        }
        let pf = if best.0 < min_corr {
            Pf::default()
        } else {
            let q = ((best.0 * strength) / GAIN_STEP).round().clamp(1.0, (GAIN_Q - 1) as f64) as u8;
            Pf { t: best.1, q }
        };
        out.push(pf);
        last = pf;
    }
    out
}

/// Context model for the pitch filter parameters.
pub struct PfModel {
    on: Vec<Ctr>,
    period: Vec<Ctr>,
    gain: Vec<Ctr>,
    raw: Vec<Ctr>,
    pub prev: Pf,
}

impl Default for PfModel {
    fn default() -> Self {
        PfModel {
            on: vec![Ctr::default(); 2],
            period: vec![Ctr::default(); 2 * 24],
            gain: vec![Ctr::default(); GAIN_Q as usize * 8],
            raw: vec![Ctr::default(); 16],
            prev: Pf::default(),
        }
    }
}

fn bit<C: Coder>(c: &mut C, ctr: &mut Ctr, b: u32) -> u32 {
    let r = c.code(b, ctr.p());
    ctr.update(r, 60);
    r
}

impl PfModel {
    /// Code one segment's parameters. Encoder: `p` is filled. Decoder: `p`
    /// is filled in.
    pub fn code<C: Coder>(&mut self, c: &mut C, p: &mut Pf) {
        let prev = self.prev;
        let on = bit(c, &mut self.on[(prev.q > 0) as usize], (p.q > 0) as u32) == 1;
        if !on {
            *p = Pf::default();
            self.prev = *p;
            return;
        }
        // period: a small step from the last one (zigzag unary, two
        // contexts: whether the last segment had the filter on), else 10
        // raw bits
        if prev.q > 0 {
            let d = p.t as i32 - prev.t as i32;
            let small = d.abs() <= 11;
            let esc = bit(c, &mut self.raw[0], !small as u32) == 1;
            if !esc {
                let zz = ((d << 1) ^ (d >> 31)) as u32;
                let mut v = 0u32;
                while v < 23 && bit(c, &mut self.period[24 + v as usize], (zz > v) as u32) == 1 {
                    v += 1;
                }
                let d = ((v >> 1) as i32) ^ -((v & 1) as i32);
                p.t = (prev.t as i32 + d).clamp(T_MIN as i32, T_MAX as i32) as usize;
            } else {
                p.t = self.raw_period(c, p.t);
            }
        } else {
            p.t = self.raw_period(c, p.t);
        }
        // gain: 3-bit tree, context: the last gain
        let base = prev.q.min(GAIN_Q - 1) as usize * 8;
        let mut node = 1usize;
        for j in (0..3).rev() {
            let b = bit(c, &mut self.gain[base + node], ((p.q as u32) >> j) & 1);
            node = node * 2 + b as usize;
        }
        p.q = ((node - 8) as u8).max(1);
        self.prev = *p;
    }

    fn raw_period<C: Coder>(&mut self, c: &mut C, t: usize) -> usize {
        let v = t.saturating_sub(T_MIN) as u32;
        let mut r = 0u32;
        for j in (0..10).rev() {
            r |= c.code((v >> j) & 1, 32768) << j;
        }
        (r as usize + T_MIN).min(T_MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postfilter_inverts_prefilter() {
        let m = 1024;
        let x: Vec<f64> = (0..8 * m).map(|i| (i as f64 * 0.05).sin() * 1000.0 + ((i * 7919) % 97) as f64).collect();
        let pf = vec![
            Pf::default(),
            Pf { t: 126, q: 5 },
            Pf { t: 126, q: 5 },
            Pf { t: 140, q: 3 },
            Pf::default(),
            Pf { t: 300, q: 7 },
            Pf { t: 299, q: 7 },
            Pf::default(),
        ];
        let p = prefilter(&x, m, &pf);
        let mut post = PostFilter::default();
        let mut y = Vec::new();
        for (s, &f) in pf.iter().enumerate() {
            let mut seg = p[s * m..(s + 1) * m].to_vec();
            post.run(&mut seg, f);
            y.extend(seg);
        }
        let err = x.iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        assert!(err < 1e-6, "max error {err}");
    }

    #[test]
    fn finds_pitch() {
        // 150 Hz voice-like pulse train at 44.1 kHz: period 294
        let x: Vec<f64> = (0..8192).map(|i| {
            let ph = (i as f64 * 150.0 / 44100.0).fract();
            (-ph * 30.0).exp() * 8000.0
        }).collect();
        let pf = analyze(&x, 1024, 8, 0.4, 0.8);
        for p in &pf[2..] {
            assert!(p.q > 0 && (p.t as i32 - 294).abs() <= 1, "{p:?}");
        }
    }
}
