//! Bit writer and reader, most significant bit first.

#[derive(Default)]
pub struct BitWriter {
    pub buf: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Write the low `n` bits of `v` (n <= 32).
    pub fn put(&mut self, v: u64, n: u32) {
        debug_assert!(n <= 32);
        if n == 0 {
            return;
        }
        self.acc = (self.acc << n) | (v & ((1u64 << n) - 1));
        self.n += n;
        while self.n >= 8 {
            self.n -= 8;
            self.buf.push((self.acc >> self.n) as u8);
        }
    }

    /// `q` zeros followed by a one.
    pub fn put_unary(&mut self, mut q: u64) {
        while q >= 32 {
            self.put(0, 32);
            q -= 32;
        }
        self.put(1, q as u32 + 1);
    }

    pub fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put(0, pad);
        }
        self.buf
    }
}

pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, acc: 0, n: 0 }
    }

    fn refill(&mut self) -> Result<(), String> {
        if self.pos >= self.data.len() {
            return Err("unexpected end of compressed data".into());
        }
        self.acc = (self.acc << 8) | self.data[self.pos] as u64;
        self.pos += 1;
        self.n += 8;
        Ok(())
    }

    pub fn get(&mut self, n: u32) -> Result<u64, String> {
        while self.n < n {
            self.refill()?;
        }
        self.n -= n;
        Ok((self.acc >> self.n) & ((1u64 << n) - 1))
    }

    pub fn get_unary(&mut self) -> Result<u64, String> {
        let mut q = 0u64;
        loop {
            if self.n == 0 {
                self.refill()?;
            }
            let window = (self.acc & ((1u64 << self.n) - 1)) as u64;
            if window == 0 {
                q += self.n as u64;
                self.n = 0;
                continue;
            }
            let top = 63 - window.leading_zeros(); // index of highest set bit
            q += (self.n - 1 - top) as u64;
            self.n = top;
            return Ok(q);
        }
    }
}
