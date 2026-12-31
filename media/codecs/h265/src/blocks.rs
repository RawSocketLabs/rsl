//! Coding trees, transform trees and uncompressed samples (7.4.3.2.1).

use crate::Error;
use crate::bits::Bits;

/// Block sizes and transform subdivision limits. Sizes are base-two
/// logarithms of side lengths in luma samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Blocks {
    /// Smallest coding block (`MinCbLog2SizeY`).
    pub min_cb: u8,

    /// Largest coding block, the root of each coding tree (`CtbLog2SizeY`).
    pub ctb: u8,

    /// Smallest transform block (`MinTbLog2SizeY`).
    pub min_tb: u8,

    /// Largest transform block (`MaxTbLog2SizeY`).
    pub max_tb: u8,

    /// Maximum transform tree depth for inter prediction.
    pub inter_depth: u8,

    /// Maximum transform tree depth for intra prediction.
    pub intra_depth: u8,
}

/// Directly coded samples, without prediction or transform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pcm {
    /// Bits stored per luma sample.
    pub luma_bits: u8,

    /// Bits stored per chroma sample, if any.
    pub chroma_bits: u8,

    /// Base-two logarithm of the smallest PCM block side.
    pub min_cb: u8,

    /// Base-two logarithm of the largest PCM block side.
    pub max_cb: u8,

    /// Whether the decoded samples must survive in-loop filtering unchanged.
    pub loop_filter_disabled: bool,
}

impl Blocks {
    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let min_cb = 3 + bits.small(3, "log2_min_luma_coding_block_size_minus3")?;
        let ctb = min_cb + bits.small(6 - min_cb, "log2_diff_max_min_luma_coding_block_size")?;
        if ctb < 4 {
            return Err(Error::Value("CtbLog2SizeY"));
        }

        // A transform must be able to split the smallest coding unit.
        let smallest_transform =
            2 + bits.small(min_cb - 3, "log2_min_luma_transform_block_size_minus2")?;
        let max_tb = smallest_transform
            + bits.small(
                ctb.min(5) - smallest_transform,
                "log2_diff_max_min_luma_transform_block_size",
            )?;
        Ok(Self {
            min_cb,
            ctb,
            min_tb: smallest_transform,
            max_tb,
            inter_depth: bits.small(
                ctb - smallest_transform,
                "max_transform_hierarchy_depth_inter",
            )?,
            intra_depth: bits.small(
                ctb - smallest_transform,
                "max_transform_hierarchy_depth_intra",
            )?,
        })
    }

    pub(crate) fn pcm(
        self,
        bits: &mut Bits<'_>,
        luma: u8,
        chroma: Option<u8>,
    ) -> Result<Option<Pcm>, Error> {
        if !bits.flag()? {
            return Ok(None);
        }
        let luma_bits = bits.byte(4)? + 1;
        let chroma_bits = bits.byte(4)? + 1;
        if luma_bits > luma || chroma.is_some_and(|depth| chroma_bits > depth) {
            return Err(Error::Value("pcm_sample_bit_depth_minus1"));
        }
        let upper = self.ctb.min(5);
        let min_cb = 3 + bits.small(upper - 3, "log2_min_pcm_luma_coding_block_size_minus3")?;
        if min_cb < self.min_cb.min(5) {
            return Err(Error::Value("Log2MinIpcmCbSizeY"));
        }
        Ok(Some(Pcm {
            luma_bits,
            chroma_bits,
            min_cb,
            max_cb: min_cb
                + bits.small(
                    upper - min_cb,
                    "log2_diff_max_min_pcm_luma_coding_block_size",
                )?,
            loop_filter_disabled: bits.flag()?,
        }))
    }
}
