//! Reading and dequantizing a transform (sections 6.4.24 to 6.4.26, 8.6 and 9.3.2).

use crate::adapt::Counts;
use crate::boolean::Boolean;
use crate::inverse::Transform;
use crate::probabilities::Bands;
use crate::tables::{AC, BAND, DC, PARETO, SMALL_BAND};
use crate::{Error, Quantizer, Segmentation};

/// Dequantization for the eight segments of a frame.
pub(super) struct Scales {
    /// Luma and chroma for each segment, each with a DC and an AC multiplier.
    pub(super) factors: [[[i64; 2]; 2]; 8],
}

impl Scales {
    pub(super) fn new(depth: u8, q: Quantizer, map: &Segmentation) -> Self {
        let table = usize::from(depth - 8) / 2;
        let base = i16::from(q.base);
        let factors = map.segments.map(|s| {
            let index = match s.quantizer {
                Some(v) if map.is_enabled && map.is_absolute => v,
                Some(v) if map.is_enabled => (base + v).clamp(0, 255),
                _ => base,
            };
            let at =
                |delta: i8| usize::from((index + i16::from(delta)).clamp(0, 255).to_le_bytes()[0]);
            [
                [DC[table][at(q.luma_dc)], AC[table][at(0)]],
                [DC[table][at(q.chroma_dc)], AC[table][at(q.chroma_ac)]],
            ]
        });
        Self { factors }
    }
}

/// The model for one transform, including the counts shared by all tiles.
pub(super) struct Tokens<'a> {
    /// Probability of zero at each adaptive branch.
    pub(super) probabilities: &'a Bands,

    /// Actual branch counts for this frame.
    pub(super) counts: &'a mut Bands<Counts>,

    /// Multipliers, DC first.
    pub(super) factors: [i64; 2],

    /// Precision of a sample.
    pub(super) depth: u8,
}

impl Tokens<'_> {
    /// Returns whether the block had any coefficient tokens. A zero token suppresses
    /// the following end-of-block decision, including across band boundaries.
    pub(super) fn read(
        &mut self,
        b: &mut Boolean<'_>,
        transform: Transform,
        start: usize,
        data: &mut [i64],
    ) -> Result<bool, Error> {
        let mut energy = [0; 1024];
        let bands: &[u8] = if transform.size == 0 {
            &SMALL_BAND
        } else {
            &BAND
        };
        let divisor = if transform.size == 3 { 2 } else { 1 };
        let bound = 1_i64 << (self.depth + 7);
        let mut check = true;
        data.fill(0);
        for (i, &index) in transform.scan().iter().enumerate() {
            let pos = usize::from(index);
            let context = if i == 0 {
                start
            } else {
                transform.context(&energy, pos)
            };
            let band = usize::from(bands[i]);
            let probabilities = self.probabilities[band][context];
            let counts = &mut self.counts[band][context];
            if check && !counts[0].read(b, probabilities[0])? {
                return Ok(i > 0);
            }
            check = counts[1].read(b, probabilities[1])?;
            if !check {
                continue;
            }
            let token = if counts[2].read(b, probabilities[2])? {
                larger(b, probabilities[2])?
            } else {
                1
            };
            energy[pos] = [0, 1, 2, 3, 3, 4, 4, 5, 5, 5, 5][token];
            let value = magnitude(b, token, self.depth)?;
            let signed = if b.bit()? { -value } else { value };
            let coefficient = signed * self.factors[usize::from(i > 0)] / divisor;
            if !(-bound..bound).contains(&coefficient) {
                return Err(Error::Value("dequantized coefficient"));
            }
            data[pos] = coefficient;
        }
        Ok(true)
    }
}

/// Tokens above one use probabilities derived from the second token decision.
/// There is an explicit row for each odd probability and an average for each even one.
fn larger(b: &mut Boolean<'_>, p: u8) -> Result<usize, Error> {
    let row = usize::from((p - 1) / 2);
    let mut branch = |node: usize| {
        let a = PARETO[row][node];
        b.read(if p & 1 == 0 {
            u8::midpoint(a, PARETO[row + 1][node])
        } else {
            a
        })
    };
    Ok(if !branch(0)? {
        if branch(1)? {
            3 + usize::from(branch(2)?)
        } else {
            2
        }
    } else if !branch(3)? {
        5 + usize::from(branch(4)?)
    } else if !branch(5)? {
        7 + usize::from(branch(6)?)
    } else {
        9 + usize::from(branch(7)?)
    })
}

/// Each category adds a binary-coded suffix to its first value. The last category
/// extends to 18 bits for 12 bit pictures.
fn magnitude(b: &mut Boolean<'_>, token: usize, depth: u8) -> Result<i64, Error> {
    const BASE: [i64; 11] = [0, 1, 2, 3, 4, 5, 7, 11, 19, 35, 67];
    const BITS: [&[u8]; 6] = [
        &[159],
        &[165, 145],
        &[173, 148, 140],
        &[176, 155, 140, 135],
        &[180, 157, 141, 134, 130],
        &[
            254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130, 129,
        ],
    ];
    let mut suffix = 0;
    if token == 10 {
        for _ in 8..depth {
            suffix = suffix * 2 + i64::from(b.read(255)?);
        }
    }
    if token >= 5 {
        for &p in BITS[token - 5] {
            suffix = suffix * 2 + i64::from(b.read(p)?);
        }
    }
    Ok(BASE[token] + suffix)
}
