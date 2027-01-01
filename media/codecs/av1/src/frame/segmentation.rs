//! Segments, which are up to 8 kinds of blocks that are coded differently.

use crate::Error;
use crate::bits::Bits;

/// What the segments of a frame are like (`segmentation_params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segmentation {
    /// Whether blocks say to which segment they belong (`segmentation_update_map`). If not, they belong to the same as in
    /// the [primary](crate::Frame::primary) reference.
    pub updates_map: bool,

    /// Whether they can say that it is the same as in that one (`segmentation_temporal_update`).
    pub is_temporal: bool,

    /// Whether the frame says what the segments are like (`segmentation_update_data`). If not, they are like in that
    /// one.
    pub updates_segments: bool,

    /// What each segment is like.
    pub segments: [Segment; 8],
}

/// What is different about the blocks of a segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segment {
    /// What is added to the index of the quantizer: -255 to 255.
    pub quantizer: Option<i16>,

    /// What is added to the strength of the loop filter: -63 to 63. It is for vertical and horizontal edges, and for the
    /// two color planes.
    pub loop_filter: [Option<i8>; 4],

    /// From which reference all blocks are predicted: 1 to 7, as an index into those of the frame plus 1, or 0 if from
    /// the frame itself.
    pub reference: Option<u8>,

    /// Whether blocks have no values of their own, only a prediction.
    pub is_skipped: bool,

    /// Whether all blocks move like the whole frame.
    pub is_global: bool,
}

impl Segmentation {
    /// Reads it. `previous` are the segments of the reference that the frame builds on, if it has one.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        previous: Option<[Segment; 8]>,
    ) -> Result<Option<Self>, Error> {
        if !bits.flag()? {
            return Ok(None);
        }
        let mut segmentation = Self {
            updates_map: true,
            is_temporal: false,
            updates_segments: true,
            segments: previous.unwrap_or_default(),
        };
        if previous.is_some() {
            segmentation.updates_map = bits.flag()?;
            segmentation.is_temporal = segmentation.updates_map && bits.flag()?;
            segmentation.updates_segments = bits.flag()?;
        }
        if segmentation.updates_segments {
            for segment in &mut segmentation.segments {
                *segment = Segment::read(bits)?;
            }
        }
        Ok(Some(segmentation))
    }
}

impl Segment {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let mut segment = Self::default();
        if bits.flag()? {
            segment.quantizer = Some(bits.signed(9)?.max(-255));
        }
        for change in &mut segment.loop_filter {
            if bits.flag()? {
                *change = Some(bits.small()?.max(-63));
            }
        }
        if bits.flag()? {
            segment.reference = Some(bits.byte(3)?);
        }
        segment.is_skipped = bits.flag()?;
        segment.is_global = bits.flag()?;
        Ok(segment)
    }
}
