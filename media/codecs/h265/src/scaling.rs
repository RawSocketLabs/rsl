//! Transform scaling lists, sections 6.5.3, 7.3.4 and 7.4.5.

use crate::Error;
use crate::bits::Bits;

/// Intra and inter defaults from table 7-6, in diagonal scan order.
const DEFAULTS: [[u8; 64]; 2] = [
    [
        16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19,
        20, 21, 20, 19, 21, 24, 22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35,
        35, 31, 29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
    ],
    [
        16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20,
        20, 20, 20, 20, 20, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28,
        28, 28, 28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
    ],
];

/// Scaling factors for the four transform sizes. [`Self::default`] gives
/// the lists used when scaling is enabled but no lists have been supplied.
/// Disabled scaling uses a factor of 16 throughout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScalingLists {
    /// Matrices for each transform size, in table 7-4 order.
    lists: [[Matrix; 6]; 4],
}

/// Compact representation of a quantization matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Matrix {
    /// Coefficients in raster order, 16 for a 4×4 matrix and 64 otherwise.
    values: [u8; 64],

    /// Separate coefficient at (0, 0) for the two largest sizes.
    dc: u8,
}

impl Default for ScalingLists {
    fn default() -> Self {
        let flat = Matrix {
            values: [16; 64],
            dc: 16,
        };
        let mut lists = [[flat; 6]; 4];
        for (group, defaults) in DEFAULTS.iter().enumerate() {
            let mut matrix = flat;
            for (index, &value) in diagonal(8).zip(defaults) {
                matrix.values[index] = value;
            }
            for size in &mut lists[1..] {
                size[group * 3..group * 3 + 3].fill(matrix);
            }
        }
        Self { lists }
    }
}

impl ScalingLists {
    /// Scale at a coefficient position. `log2_size` runs from 2 to 5.
    /// Matrix numbers 0, 1 and 2 are for intra luma, Cb and Cr, and 3,
    /// 4 and 5 are their inter counterparts. Returns `None` for an unknown
    /// size or matrix, or coordinates outside the transform.
    #[must_use]
    pub fn factor(&self, log2_size: u8, matrix: u8, x: u8, y: u8) -> Option<u8> {
        let size = usize::from(log2_size.checked_sub(2)?);
        let list = self.lists.get(size)?.get(usize::from(matrix))?;
        if x >= 1 << log2_size || y >= 1 << log2_size {
            return None;
        }
        if size >= 2 && x == 0 && y == 0 {
            return Some(list.dc);
        }
        let shift = size.saturating_sub(1);
        let stride = if size == 0 { 4 } else { 8 };
        Some(list.values[usize::from(y >> shift) * stride + usize::from(x >> shift)])
    }

    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let mut result = Self::default();
        for (size, group) in result.lists.iter_mut().enumerate() {
            let step = if size == 3 { 3 } else { 1 };
            for id in (0..6).step_by(step) {
                if bits.flag()? {
                    group[id] = Matrix::read(bits, size)?;
                } else {
                    let delta = bits.ue()? as usize;
                    if delta > id / step {
                        return Err(Error::Value("scaling_list_pred_matrix_id_delta"));
                    }
                    if delta != 0 {
                        group[id] = group[id - delta * step];
                    }
                }
            }
        }

        // In 4:4:4, a 32×32 chroma transform uses the values and DC
        // coefficient of the corresponding 16×16 matrix (7-50, 7-51).
        for id in [1, 2, 4, 5] {
            result.lists[3][id] = result.lists[2][id];
        }
        Ok(result)
    }
}

impl Matrix {
    fn read(bits: &mut Bits<'_>, size: usize) -> Result<Self, Error> {
        let mut next = 8_u8;
        if size > 1 {
            let dc = bits.se()?;
            if !(-7..=247).contains(&dc) {
                return Err(Error::Value("scaling_list_dc_coef_minus8"));
            }
            next = (dc + 8).to_le_bytes()[0];
        }
        let mut matrix = Self {
            values: [16; 64],
            dc: next,
        };
        for index in diagonal(if size == 0 { 4 } else { 8 }) {
            let delta =
                i8::try_from(bits.se()?).map_err(|_| Error::Value("scaling_list_delta_coef"))?;
            next = next.wrapping_add_signed(delta);
            if next == 0 {
                return Err(Error::Value("ScalingList"));
            }
            matrix.values[index] = next;
        }
        Ok(matrix)
    }
}

/// Raster indices on successive diagonals, each starting at the left or
/// bottom edge and running up and right.
fn diagonal(side: usize) -> impl Iterator<Item = usize> {
    (0..2 * side - 1).flat_map(move |sum| {
        (sum.saturating_sub(side - 1)..=sum.min(side - 1)).map(move |x| (sum - x) * side + x)
    })
}
