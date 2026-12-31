//! Sequence and frame headers for a single-layer AV1 stream (sections 5.5 and 5.9).

use alloc::vec::Vec;
use media_picture::{Format, Range, Siting};

use super::{EncodeError, FrameKind};

/// Maximum parameters (Annex A.3). An arbitrary lossless frame need not fit a
/// particular delivery bitrate. No decoder buffer model is signalled.
const LEVEL: u8 = 31;

/// Space for one uncompressed header with no extension, metadata or grain.
#[derive(Default)]
struct Bits {
    /// Partially filled last bytes have zeros in the low bits.
    bytes: [u8; 32],

    /// Number of bits already written.
    count: usize,
}

impl Bits {
    fn put(&mut self, width: u32, value: u32) {
        for bit in (0..width).rev() {
            let set = (value >> bit) & 1 != 0;
            self.bytes[self.count / 8] |= u8::from(set) << (7 - self.count % 8);
            self.count += 1;
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.count.div_ceil(8)]
    }
}

/// The four configuration bytes of `av1C` followed by the same sequence
/// header OBU that starts every sample with a random-access picture.
pub(super) fn setup(format: Format) -> Result<Vec<u8>, EncodeError> {
    let position = match format.siting {
        Siting::Unspecified => 0_u8,
        Siting::Left => 1,
        Siting::TopLeft => 2,
        _ => return Err(EncodeError::Color),
    };
    let color = format.color;
    if !matches!(color.primaries, 1 | 2 | 4..=12 | 22)
        || !matches!(color.transfer, 1 | 2 | 4..=18)
        || !matches!(color.matrix, 1 | 2 | 4..=14)
        || (color.primaries == 2 && matches!(color.matrix, 12 | 13))
    {
        return Err(EncodeError::Color);
    }
    let mut out = Bits::default();

    // Main profile video. The container supplies presentation times.
    out.put(5, 0);
    out.put(2, 0); // No timing info or initial display delay.
    out.put(5, 0); // One operating point.
    out.put(12, 0);
    out.put(5, LEVEL.into());
    out.put(1, 0);
    let width = (format.width - 1).bit_width().max(1);
    let height = (format.height - 1).bit_width().max(1);
    out.put(4, width - 1);
    out.put(4, height - 1);
    out.put(width, format.width - 1);
    out.put(height, format.height - 1);

    // No frame IDs, 64×64 superblocks, neither intra filter.
    out.put(4, 0);
    out.put(5, 0); // No compound, warped motion, dual filters or order hints.
    out.put(2, 0); // Force screen content tools off.
    out.put(3, 0); // No super-resolution, CDEF or restoration.
    out.put(2, 0); // Eight bits, with chroma.
    let codes = [color.primaries, color.transfer, color.matrix];
    let described = codes != [2; 3];
    out.put(1, described.into());
    if described {
        for code in codes {
            out.put(8, code.into());
        }
    }
    out.put(1, (color.range == Range::Full).into());
    out.put(2, position.into());
    out.put(2, 0); // Shared chroma deltas, no film grain.
    out.put(1, 1); // Sequence trailing bit.

    let body = out.bytes();
    let mut setup = Vec::new();
    setup.try_reserve_exact(6 + body.len())?;
    setup.extend_from_slice(&[0x81, LEVEL, 0x0c | position, 0]);
    setup.extend_from_slice(&[0x0a, body.len().to_le_bytes()[0]]);
    setup.extend_from_slice(body);
    Ok(setup)
}

/// Append the frame OBU and a single group containing all its tiles.
pub(super) fn frame(
    format: Format,
    quantizer: u8,
    kind: FrameKind,
    setup: &[u8],
    tiles: &[Vec<u8>; 2],
    sample: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let mut out = Bits::default();
    let inter = kind == FrameKind::Inter;
    if inter {
        out.put(4, 3); // New, shown inter frame.
        out.put(3, 0); // No error resilience, adaptive CDFs, sequence dimensions.
        out.put(3, 7); // Start with the default probabilities (PRIMARY_REF_NONE).
        out.put(8, 1); // Replace slot zero.
        out.put(21, 0); // All seven references name slot zero.
        out.put(1, 0); // No render resize.
        out.put(5, 0); // Quarter-pixel precision, regular filter, simple motion.
    } else {
        out.put(4, 1); // New, shown keyframe.
        out.put(3, 0); // Adaptive CDFs, sequence dimensions, no render resize.
    }
    out.put(1, 1); // Discard probabilities at frame end.
    out.put(1, 1); // Uniform tiling.
    let split = !tiles[1].is_empty();
    if split {
        // Two uniform columns. Frames that need this have at least 36 superblock columns.
        out.put(2, 2);
    } else if format.width > 64 {
        out.put(1, 0);
    }
    if format.height > 64 {
        out.put(1, 0);
    }
    if split {
        out.put(1, 0); // Tile zero provides the unused frame-end probabilities.
        out.put(2, 3); // Four bytes for the first tile's length minus one.
    }
    out.put(8, quantizer.into());
    out.put(3, 0); // No deltas.
    out.put(2, 0); // No matrix or segmentation.
    if quantizer != 0 {
        out.put(1, 0); // No per-block quantizer changes.
        out.put(12, 0); // Neither luma edge is filtered.
        out.put(4, 0); // No sharpness or loop filter deltas.
        out.put(1, 0); // Largest transform that fits the block.
    }
    if inter {
        out.put(1, 0); // One reference per block.
    }
    out.put(1, 1); // Reduced transform set.
    if inter {
        out.put(7, 0); // Identity motion for every reference.
    }

    // Each tile contains its own trailing bit. The uncompressed frame
    // header only has zero padding up to the next byte.
    let header = out.bytes();
    let mut len = header.len() + tiles[0].len() + tiles[1].len() + if split { 5 } else { 0 };
    let sequence = if inter { &[] } else { &setup[4..] };
    let size_bytes = len.bit_width().div_ceil(7) as usize;
    let total = sequence.len() + 1 + size_bytes + len;
    sample.try_reserve(total.saturating_sub(sample.len()))?;
    sample.clear();
    sample.extend_from_slice(sequence);
    sample.push(0x32);
    while len >= 128 {
        sample.push(len.to_le_bytes()[0] | 0x80);
        len >>= 7;
    }
    sample.push(len.to_le_bytes()[0]);
    sample.extend_from_slice(header);
    if split {
        sample.push(0); // The whole group, padded to the next byte.
        let first = tiles[0].len() - 1;
        sample.extend_from_slice(&first.to_le_bytes()[..4]);
    }
    for tile in tiles {
        sample.extend_from_slice(tile);
    }
    Ok(())
}
