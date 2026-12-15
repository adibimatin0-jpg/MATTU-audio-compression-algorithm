//! Context-mixing model for prediction residuals.
//!
//! A residual `u` (zig-zag mapped, so u >= 0) is split into
//! - bucket `b` = bit length of u (0 for u = 0), coded as 6 binary decisions
//!   down a tree, each predicted by several context models and a mixer;
//! - the bits of u below its top bit, the first two modeled by (b, position),
//!   the rest by bit position only.

use crate::cm::{Apm, Coder, Ctr, Mixer, Stretch};

const SLOTS: usize = 2; // first / second coded channel of a frame
const E: usize = 48; // energy context values
const NODES: usize = 64; // bucket tree nodes (6 levels)
const NB: usize = 32; // bucket values kept in contexts (capped)
const INPUTS: usize = 6;
const LIMIT: u8 = 255;

#[inline]
fn bitlen(v: u64) -> usize {
    (64 - v.leading_zeros()) as usize
}

#[derive(Clone, Copy, Default)]
struct SlotState {
    fast: u64, // running averages of u, scaled by 16
    slow: u64,
    b1: usize, // previous buckets
    b2: usize,
}

pub struct ResidualModel {
    st: Stretch,
    state: [SlotState; SLOTS],
    t_fast: Vec<Ctr>,
    t_slow: Vec<Ctr>,
    t_hist: Vec<Ctr>,
    t_other: Vec<Ctr>,
    t_both: Vec<Ctr>,
    mixer: Mixer,
    apm: Apm,
    mant_hi: Vec<Ctr>,
    mant_lo: Vec<Ctr>,
}

impl ResidualModel {
    pub fn new() -> Self {
        ResidualModel {
            st: Stretch::new(),
            state: [SlotState::default(); SLOTS],
            t_fast: vec![Ctr::default(); SLOTS * E * NODES],
            t_slow: vec![Ctr::default(); SLOTS * E * NODES],
            t_hist: vec![Ctr::default(); SLOTS * NB * NB * NODES],
            t_other: vec![Ctr::default(); SLOTS * NB * E * NODES],
            t_both: vec![Ctr::default(); SLOTS * E * E * NODES],
            mixer: Mixer::new(INPUTS, SLOTS * NODES, 1),
            apm: Apm::new(SLOTS * E * NODES),
            mant_hi: vec![Ctr::default(); SLOTS * 64 * 4 * E],
            mant_lo: vec![Ctr::default(); SLOTS * 64 * 64],
        }
    }

    /// Code one residual. `u` is ignored when decoding. `other` is the bucket
    /// of the other channel's residual at the same time (0 if none).
    pub fn code<C: Coder>(&mut self, c: &mut C, slot: usize, u: u64, other: usize) -> u64 {
        let s = self.state[slot];
        let ef = bitlen(s.fast).min(E - 1);
        let es = bitlen(s.slow).min(E - 1);
        let b1 = s.b1.min(NB - 1);
        let b2 = s.b2.min(NB - 1);
        let other = other.min(NB - 1);
        let b_in = bitlen(u);

        // ---- bucket, 6 bits MSB first
        let mut node = 1usize;
        for i in (0..6).rev() {
            let i_fast = (slot * E + ef) * NODES + node;
            let i_slow = (slot * E + es) * NODES + node;
            let i_hist = ((slot * NB + b1) * NB + b2) * NODES + node;
            let i_other = ((slot * NB + other) * E + ef) * NODES + node;
            let i_both = ((slot * E + ef) * E + es) * NODES + node;
            let ps = [
                self.t_fast[i_fast].p(),
                self.t_slow[i_slow].p(),
                self.t_hist[i_hist].p(),
                self.t_other[i_other].p(),
                self.t_both[i_both].p(),
            ];
            for (k, &p) in ps.iter().enumerate() {
                self.mixer.set_input(k, self.st.get((p >> 4) as i32));
            }
            self.mixer.set_input(5, 256);
            let pm = self.mixer.mix(slot * NODES + node);
            let pa = self.apm.refine(self.st.get(pm), i_fast);
            let p = ((pm + 3 * pa) >> 2).clamp(1, 4095);
            let bit = c.code(((b_in >> i) & 1) as u32, (p as u32) << 4);
            self.t_fast[i_fast].update(bit, LIMIT);
            self.t_slow[i_slow].update(bit, LIMIT);
            self.t_hist[i_hist].update(bit, LIMIT);
            self.t_other[i_other].update(bit, LIMIT);
            self.t_both[i_both].update(bit, LIMIT);
            self.mixer.update(bit);
            self.apm.update(bit, 6);
            node = node * 2 + bit as usize;
        }
        let b = node - NODES;

        // ---- bits below the top bit
        let mut v: u64 = if b == 0 { 0 } else { 1 };
        for i in (0..b.saturating_sub(1)).rev() {
            let pos = b - 2 - i; // 0 = just below the top bit
            let ctr = if pos < 2 {
                let part = (v as usize) & 3; // 1, 2 or 3 so far
                &mut self.mant_hi[((slot * 64 + b) * 4 + part) * E + ef]
            } else {
                &mut self.mant_lo[(slot * 64 + b) * 64 + i]
            };
            let bit = c.code(((u >> i) & 1) as u32, ctr.p());
            ctr.update(bit, 60);
            v = (v << 1) | bit as u64;
        }

        // ---- state
        let st = &mut self.state[slot];
        let x = v.min(1 << 40) << 4;
        st.fast = st.fast + (x >> 2) - (st.fast >> 2);
        st.slow = st.slow + (x >> 5) - (st.slow >> 5);
        st.b2 = st.b1;
        st.b1 = b;
        v
    }
}

#[inline]
pub fn bucket(u: u64) -> usize {
    bitlen(u)
}
