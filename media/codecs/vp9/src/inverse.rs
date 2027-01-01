//! Inverse transforms (section 8.7). The products for 10 and 12 bit pictures and the
//! unrounded rotations of the asymmetric sine transform need more than 32 bits.

use crate::Error;
use crate::tables::{COL_SCAN, COS, DEFAULT_SCAN, ROW_SCAN};

/// Transform types by axis. Only luma intra blocks smaller than 32 have a choice.
#[derive(Clone, Copy)]
pub(super) struct Transform {
    /// Logarithm of the side in units of four samples.
    pub(super) size: usize,

    /// Whether rows use the asymmetric sine transform.
    rows: bool,

    /// Whether columns use the asymmetric sine transform.
    columns: bool,
}

impl Transform {
    /// The default mode, zero, also selects the cosine transform for chroma and inter.
    pub(super) fn new(size: usize, mode: u8) -> Self {
        Self {
            size,
            rows: size < 3 && matches!(mode, 2 | 4 | 6 | 7 | 9),
            columns: size < 3 && matches!(mode, 1 | 4 | 5 | 8 | 9),
        }
    }

    /// Coefficient positions in coding order, section 6.4.25.
    pub(super) fn scan(self) -> &'static [u16] {
        match (self.rows, self.columns) {
            (false, true) => ROW_SCAN[self.size],
            (true, false) => COL_SCAN[self.size],
            _ => DEFAULT_SCAN[self.size],
        }
    }

    /// Energy of the neighbors in scan order (section 9.3.2).
    pub(super) fn context(self, energy: &[u8], pos: usize) -> usize {
        let side = 4 << self.size;
        let left = !pos.is_multiple_of(side);
        let top = pos >= side;
        if !left || (top && self.rows && !self.columns) {
            usize::from(energy[pos - side])
        } else if !top || (self.columns && !self.rows) {
            usize::from(energy[pos - 1])
        } else {
            usize::from((energy[pos - side] + energy[pos - 1]).div_ceil(2))
        }
    }

    /// Turn already dequantized coefficients into differences from the prediction.
    pub(super) fn inverse(self, data: &mut [i64], lossless: bool, depth: u8) -> Result<(), Error> {
        let mut precision = Precision::default();
        let side = 4 << self.size;
        let mut column = [0; 32];
        let shift = if lossless { 0 } else { (4 + self.size).min(6) };
        let bias = (1 << shift) >> 1;
        for row in data.chunks_exact_mut(side) {
            precision.line(row, self.rows, lossless, 2);
        }
        for x in 0..side {
            for (to, &from) in column.iter_mut().zip(data[x..].iter().step_by(side)) {
                *to = from;
            }
            precision.line(&mut column[..side], self.columns, lossless, 0);
            for (to, value) in data[x..].iter_mut().step_by(side).zip(column) {
                *to = (value + bias) >> shift;
            }
        }
        precision.check(depth)
    }
}

/// Track the bits needed by the signed values written to T (section 8.7.1.1).
/// Dequantization limits the inputs to 20 signed bits. The two transform passes
/// and the 14 fractional bits of a rotation fit in i64 even for invalid streams.
/// Accumulate the range check and report once before adding any samples.
#[derive(Default)]
struct Precision {
    /// Union of the non-sign bits of all constrained intermediate values.
    used: i64,
}

impl Precision {
    fn keep(&mut self, value: i64) -> i64 {
        self.used |= if value < 0 { !value } else { value };
        value
    }

    fn check(self, depth: u8) -> Result<(), Error> {
        if self.used >= 1 << (depth + 7) {
            Err(Error::Value("inverse transform"))
        } else {
            Ok(())
        }
    }

    fn line(&mut self, t: &mut [i64], sine: bool, lossless: bool, shift: u32) {
        if lossless {
            self.walsh(t, shift);
        } else if sine {
            if t.len() == 4 {
                self.sine4(t);
            } else {
                self.asymmetric(t);
            }
        } else {
            let n = t.len().ilog2();
            for i in 0..t.len() {
                let j = reverse(i, n);
                if j > i {
                    t.swap(i, j);
                }
            }
            self.cosine(t);
        }
    }

    /// Butterfly B. Its optional flip exchanges the two outputs.
    fn rotate(&mut self, t: &mut [i64], a: usize, b: usize, angle: usize, flip: bool) {
        // Use the full products even for odd multiples of 16. The two-multiply
        // shortcut in section 8.7.1.1 needs extra range for its unscaled sum
        // and difference in some libvpx streams (resize-fp-tiles-16).
        let (first, second) = rotation(t[a], t[b], angle);
        let (left, right) = if flip { (b, a) } else { (a, b) };
        t[left] = self.keep(round(first));
        t[right] = self.keep(round(second));
    }

    /// Butterfly H. The flipped form simply calls this with the indices exchanged.
    fn pair(&mut self, t: &mut [i64], a: usize, b: usize) {
        let (sum, difference) = (t[a] + t[b], t[a] - t[b]);
        t[a] = self.keep(sum);
        t[b] = self.keep(difference);
    }

    /// Inverse DCT on input in bit-reversed order. The first half is the next smaller DCT.
    fn cosine(&mut self, t: &mut [i64]) {
        let len = t.len();
        let half = len / 2;
        let quarter = len / 4;
        let eighth = len / 8;
        if len == 4 {
            self.rotate(t, 0, 1, 16, true);
        } else {
            self.cosine(&mut t[..half]);
        }
        for i in 0..quarter {
            self.rotate(t, half + i, len - 1 - i, 32 - reverse(half + i, 5), false);
        }
        for i in (half..len).step_by(4).take(eighth) {
            self.pair(t, i, i + 1);
            self.pair(t, i + 3, i + 2);
        }
        if len == 32 {
            for (a, b, angle) in [(30, 17, 28), (22, 25, 84), (26, 21, 12), (18, 29, 68)] {
                self.rotate(t, a, b, angle, true);
            }
            self.combine(&mut t[half..], 4);
        }
        if len >= 16 {
            for i in 0..len / 16 {
                self.rotate(t, len - eighth / 2 - 1 - i, half + eighth / 2 + i, 24, true);
                self.rotate(
                    t,
                    len - eighth / 2 - 1 - quarter - i,
                    half + quarter + eighth / 2 + i,
                    72,
                    true,
                );
            }
            self.combine(&mut t[half..], quarter);
        }
        for i in 0..eighth {
            self.rotate(t, len - eighth - 1 - i, half + eighth + i, 16, true);
        }
        for i in 0..half {
            self.pair(t, i, len - 1 - i);
        }
    }

    /// Adjacent groups have opposite directions.
    fn combine(&mut self, t: &mut [i64], width: usize) {
        for (j, group) in t.chunks_exact_mut(width).enumerate() {
            for i in 0..width / 2 {
                let other = width - 1 - i;
                if j & 1 == 0 {
                    self.pair(group, i, other);
                } else {
                    self.pair(group, other, i);
                }
            }
        }
    }

    #[expect(
        clippy::many_single_char_names,
        reason = "the four inputs and partial sums of section 8.7.1.6"
    )]
    fn sine4(&mut self, t: &mut [i64]) {
        let (a, b, c, d) = (t[0], t[1], t[2], t[3]);
        let x = 5283 * a + 15212 * c + 9929 * d;
        let y = 9929 * a - 5283 * c - 15212 * d;
        let z = 13377 * b;
        let v = self.keep(a - c + d);
        t[0] = self.keep(round(x + z));
        t[1] = self.keep(round(y + z));
        t[2] = self.keep(round(13377 * v));
        t[3] = self.keep(round(x + y - z));
    }

    /// SB followed by SH. Round after the sum or difference of two rotated values.
    fn stage(&mut self, t: &mut [i64], rotations: &[(usize, usize, usize)]) {
        let mut s = [0; 16];
        for &(a, b, angle) in rotations {
            (s[b], s[a]) = rotation(t[a], t[b], angle);
        }
        let half = t.len() / 2;
        for i in 0..half {
            t[i] = self.keep(round(s[i] + s[half + i]));
            t[half + i] = self.keep(round(s[i] - s[half + i]));
        }
    }

    /// Inverse ADST of 8 or 16 samples.
    fn asymmetric(&mut self, t: &mut [i64]) {
        let len = t.len();
        let mut tmp = [0; 16];
        for i in (0..len).step_by(2) {
            tmp[i] = t[len - i - 1];
            tmp[i + 1] = t[i];
        }
        let s = &mut tmp[..len];
        if len == 8 {
            self.stage(s, &[(0, 1, 30), (2, 3, 22), (4, 5, 14), (6, 7, 6)]);
        } else {
            self.stage(
                s,
                &[
                    (0, 1, 31),
                    (2, 3, 27),
                    (4, 5, 23),
                    (6, 7, 19),
                    (8, 9, 15),
                    (10, 11, 11),
                    (12, 13, 7),
                    (14, 15, 3),
                ],
            );
            self.stage(
                &mut s[8..],
                &[(0, 1, 28), (2, 3, 12), (4, 5, 124), (6, 7, 108)],
            );
            for i in 0..4 {
                self.pair(s, i, i + 4);
            }
        }
        for (i, group) in s.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            self.stage(&mut group[4..], &[(0, 1, 24), (3, 2, 8)]);
            self.pair(group, 0, 2);
            self.pair(group, 1, 3);
            for j in 0..2 {
                let a = 2 + 4 * j;
                if len == 8 {
                    self.rotate(group, a, a + 1, 16, true);
                } else {
                    self.rotate(group, a, a + 1, 48 + 64 * (i ^ j), false);
                }
            }
        }
        for (i, to) in t.iter_mut().enumerate() {
            let value = s[reverse(i ^ (i >> 1), len.ilog2())];
            let negate = if len == 8 {
                i & 1 == 1
            } else {
                matches!(i, 1 | 3 | 13 | 15)
            };
            *to = self.keep(if negate { -value } else { value });
        }
    }

    /// Reversible 4 by 4 transform. Only the row pass removes the quantizer's factor of four.
    #[expect(
        clippy::many_single_char_names,
        reason = "the five registers of section 8.7.1.10"
    )]
    fn walsh(&mut self, t: &mut [i64], shift: u32) {
        let mut a = t[0] >> shift;
        let mut c = t[1] >> shift;
        let mut d = t[2] >> shift;
        let mut b = t[3] >> shift;
        a += c;
        d -= b;
        let e = (a - d) >> 1;
        b = e - b;
        c = e - c;
        t.copy_from_slice(&[a - b, b, c, d + c].map(|v| self.keep(v)));
    }
}

fn reverse(index: usize, bits: u32) -> usize {
    index.reverse_bits() >> (usize::BITS - bits)
}

fn cos(angle: usize) -> i64 {
    let angle = angle & 127;
    match angle {
        0..=32 => COS[angle],
        33..=64 => -COS[64 - angle],
        65..=96 => -COS[angle - 64],
        _ => COS[128 - angle],
    }
}

fn round(v: i64) -> i64 {
    (v + 8192) >> 14
}

/// The two outputs before rounding. A sine is the cosine a quarter turn earlier.
fn rotation(x: i64, y: i64, angle: usize) -> (i64, i64) {
    let c = cos(angle);
    let s = cos(angle + 96);
    (x * c - y * s, x * s + y * c)
}
