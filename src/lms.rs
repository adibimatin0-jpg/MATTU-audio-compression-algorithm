//! Stage-2 prediction: sign-error LMS filters that adapt sample by sample,
//! and a stage-3 mixer that learns how much to trust each filter.
//! They run on the LPC residual and remove correlation the per-frame LPC
//! missed (long filters see more history than LPC order 32). Integer only,
//! wrapping arithmetic, so encoder and decoder stay in step on any machine.

pub struct Lms {
    n: usize,
    shift: u32,
    w: Vec<i32>,
    x: Vec<i32>, // inputs, stored twice so the window is contiguous
    a: Vec<i32>, // adapt steps, same layout
    pos: usize,
    avg: i64,
    off: bool,
}

const CLAMP: i64 = 1 << 20;

impl Lms {
    pub fn new(n: usize, shift: u32) -> Self {
        Lms { n, shift, w: vec![0; n], x: vec![0; 2 * n], a: vec![0; 2 * n], pos: 0, avg: 0, off: false }
    }

    fn with(n: usize, shift: u32) -> Self {
        let mut l = Lms::new(n.max(1), shift);
        l.off = n == 0;
        l
    }

    #[inline]
    pub fn predict(&self) -> i64 {
        if self.off {
            return 0;
        }
        let x = &self.x[self.pos..self.pos + self.n];
        let mut dot: i64 = 0;
        for (&w, &v) in self.w.iter().zip(x) {
            dot += w as i64 * v as i64;
        }
        (dot >> self.shift).clamp(-(1 << 40), 1 << 40)
    }

    /// Move the weights toward a smaller error.
    #[inline]
    pub fn adapt(&mut self, err: i64) {
        if err == 0 {
            return;
        }
        let a = &self.a[self.pos..self.pos + self.n];
        if err > 0 {
            for (w, &s) in self.w.iter_mut().zip(a) {
                *w = w.wrapping_add(s);
            }
        } else {
            for (w, &s) in self.w.iter_mut().zip(a) {
                *w = w.wrapping_sub(s);
            }
        }
    }

    /// Append the newest input sample.
    #[inline]
    pub fn push(&mut self, v: i64) {
        let v = v.clamp(-CLAMP, CLAMP);
        let mag = v.abs();
        let step = if mag == 0 {
            0
        } else if mag > 3 * self.avg {
            32
        } else if 3 * mag > 4 * self.avg {
            16
        } else {
            8
        };
        let step = if v < 0 { -step } else { step };
        self.avg += (mag - self.avg) / 16;
        // slide window: oldest at pos+1 after the write
        let n = self.n;
        self.x[self.pos] = v as i32;
        self.x[self.pos + n] = v as i32;
        self.a[self.pos] = step;
        self.a[self.pos + n] = step;
        self.pos += 1;
        if self.pos == n {
            self.pos = 0;
        }
    }
}

/// The per-channel cascade: LMS filters in series on the LPC residual
/// (each predicts what the filters before it left over), then, for the second
/// channel of a stereo pair, a filter fed by the first channel's residual at
/// the same moment. A stage-3 mixer combines all predictions.
pub struct Stage2 {
    filters: Vec<Lms>,
    cross: Lms,
    has_cross: bool,
    /// Weights (Q14) for combining the predictions.
    mw: Vec<i64>,
    mstep: i64,
    p: Vec<i64>,
    e: Vec<i64>,
}

#[derive(Clone, Debug)]
pub struct Stage2Settings {
    /// (taps, shift) of each cascade filter, in order.
    pub filters: Vec<(usize, u32)>,
    /// (taps, shift) of the cross-channel filter; 0 taps = none.
    pub cross: (usize, u32),
    /// Step for the weights combining the predictions (0 = plain sum).
    pub mix_step: i64,
}

impl Default for Stage2Settings {
    fn default() -> Self {
        Stage2Settings { filters: vec![(512, 16), (16, 14), (4, 12), (2, 12)], cross: (16, 14), mix_step: 256 }
    }
}

impl Stage2 {
    pub fn new(s: &Stage2Settings) -> Self {
        let k = s.filters.len() + 1;
        Stage2 {
            filters: s.filters.iter().map(|&(n, sh)| Lms::with(n, sh)).collect(),
            cross: Lms::with(s.cross.0, s.cross.1),
            has_cross: s.cross.0 > 0,
            mw: vec![1 << 14; k],
            mstep: s.mix_step,
            p: vec![0; k],
            e: vec![0; k + 1],
        }
    }

    fn predictions(&mut self, other: Option<i64>) {
        for (i, f) in self.filters.iter().enumerate() {
            self.p[i] = f.predict();
        }
        let k = self.filters.len();
        self.p[k] = match other {
            Some(o) if self.has_cross => {
                self.cross.push(o);
                self.cross.predict()
            }
            _ => 0,
        };
    }

    #[inline]
    fn combine(&self) -> i64 {
        if self.mstep == 0 {
            return self.p.iter().fold(0i64, |a, &b| a.wrapping_add(b));
        }
        let s: i64 = self.mw.iter().zip(&self.p).map(|(&w, &p)| w.wrapping_mul(p)).fold(0, i64::wrapping_add);
        s >> 14
    }

    /// Encoder: LPC residual `e1` -> final residual. `other` = the first
    /// channel's final residual at this time, if this is a second channel.
    pub fn encode(&mut self, e1: i64, other: Option<i64>) -> i64 {
        self.predictions(other);
        let r = e1.wrapping_sub(self.combine());
        self.finish(e1, r, other.is_some());
        r
    }

    /// Decoder: final residual -> LPC residual.
    pub fn decode(&mut self, r: i64, other: Option<i64>) -> i64 {
        self.predictions(other);
        let e1 = r.wrapping_add(self.combine());
        self.finish(e1, r, other.is_some());
        e1
    }

    #[inline]
    fn finish(&mut self, e1: i64, r: i64, cross: bool) {
        let k = self.filters.len();
        self.e[0] = e1;
        for i in 0..=k {
            self.e[i + 1] = self.e[i].wrapping_sub(self.p[i]);
        }
        for (i, f) in self.filters.iter_mut().enumerate() {
            f.adapt(self.e[i + 1]);
            f.push(self.e[i]);
        }
        if cross && self.has_cross {
            self.cross.adapt(self.e[k + 1]);
        }
        if self.mstep != 0 && r != 0 {
            let sr = r.signum();
            for (w, p) in self.mw.iter_mut().zip(&self.p) {
                *w = (*w + sr * p.signum() * self.mstep).clamp(-(1 << 16), 1 << 16);
            }
        }
    }
}
