//! Context initialization from section 9.3.2.2. Each table below is grouped
//! by initialization type (I, P, B), with 154 in unused positions.

use super::arithmetic::Context;
use crate::{Slice, SliceKind};

/// Probability states that can carry across segment and row boundaries.
#[derive(Clone)]
pub(super) struct Contexts {
    /// Persistent Rice statistics by component class and transform use.
    pub(super) rice: [u8; 4],

    /// Merging SAO parameters with a neighbor.
    pub(super) sao_merge: Context,

    /// Whether a component uses SAO.
    pub(super) sao_type: Context,

    /// Coding tree split, by neighboring depths.
    pub(super) split: [Context; 3],

    /// Bypass of transform and quantization.
    pub(super) bypass: Context,

    /// Skipped inter coding units.
    pub(super) skip: [Context; 3],

    /// Intra versus inter coding.
    pub(super) intra: Context,

    /// Prediction block partition.
    pub(super) partition: [Context; 4],

    /// Intra mode taken from the three candidates.
    pub(super) most_probable: Context,

    /// Chroma intra prediction mode.
    pub(super) chroma_mode: Context,

    /// Presence of any residual in an inter coding unit.
    pub(super) root: Context,

    /// Motion merge.
    pub(super) merge: Context,

    /// First merge candidate.
    pub(super) merge_index: Context,

    /// List selection for inter prediction.
    pub(super) direction: [Context; 5],

    /// Reference list index.
    pub(super) reference: [Context; 2],

    /// Motion vector predictor selection.
    pub(super) predictor: Context,

    /// Transform tree split, by block size.
    pub(super) split_transform: [Context; 3],

    /// Coded block flags for luma.
    pub(super) luma: [Context; 2],

    /// Coded block flags for both chroma planes.
    pub(super) chroma: [Context; 5],

    /// Motion vector difference magnitude.
    pub(super) motion: [Context; 2],

    /// Coding unit quantizer delta.
    pub(super) qp: [Context; 2],

    /// Skipped transform, by luma or chroma.
    pub(super) transform_skip: [Context; 2],

    /// Last coefficient horizontal prefix.
    pub(super) last_x: [Context; 18],

    /// Last coefficient vertical prefix.
    pub(super) last_y: [Context; 18],

    /// Presence of nonzero coefficients in a 4×4 group.
    pub(super) group: [Context; 4],

    /// Significance of individual coefficients.
    pub(super) significant: [Context; 44],

    /// Absolute coefficient greater than one.
    pub(super) greater_one: [Context; 24],

    /// Absolute coefficient greater than two.
    pub(super) greater_two: [Context; 6],

    /// Use of explicit residual prediction.
    pub(super) rdpcm: [Context; 2],

    /// Direction of explicit residual prediction.
    pub(super) vertical: [Context; 2],

    /// Use of a local chroma QP offset.
    pub(super) chroma_offset: Context,

    /// Index of the local chroma QP offset.
    pub(super) offset_index: Context,

    /// Magnitude of the cross-component scale.
    pub(super) scale: [Context; 8],

    /// Sign of the cross-component scale.
    pub(super) scale_sign: [Context; 2],
}

impl Contexts {
    pub(super) fn new(slice: &Slice) -> Self {
        let swap = slice.prediction.as_ref().is_some_and(|p| p.swap_init);
        let kind = match slice.kind {
            SliceKind::I => 0,
            SliceKind::P => 1 + usize::from(swap),
            SliceKind::B => 2 - usize::from(swap),
        };
        let new = |init| Context::new(init, slice.qp);
        Self {
            rice: [0; 4],
            sao_merge: new(SAO_MERGE[kind]),
            sao_type: new(SAO_TYPE[kind]),
            split: SPLIT[kind].map(new),
            bypass: new(BYPASS[kind]),
            skip: SKIP[kind].map(new),
            intra: new(INTRA[kind]),
            partition: PARTITION[kind].map(new),
            most_probable: new(MOST_PROBABLE[kind]),
            chroma_mode: new(CHROMA_MODE[kind]),
            root: new(ROOT[kind]),
            merge: new(MERGE[kind]),
            merge_index: new(MERGE_INDEX[kind]),
            direction: DIRECTION[kind].map(new),
            reference: REFERENCE[kind].map(new),
            predictor: new(PREDICTOR[kind]),
            split_transform: SPLIT_TRANSFORM[kind].map(new),
            luma: LUMA[kind].map(new),
            chroma: CHROMA[kind].map(new),
            motion: MOTION[kind].map(new),
            qp: QP[kind].map(new),
            transform_skip: TRANSFORM_SKIP[kind].map(new),
            last_x: LAST_X[kind].map(new),
            last_y: LAST_Y[kind].map(new),
            group: GROUP[kind].map(new),
            significant: SIGNIFICANT[kind].map(new),
            greater_one: GREATER_ONE[kind].map(new),
            greater_two: GREATER_TWO[kind].map(new),
            rdpcm: RDPCM[kind].map(new),
            vertical: VERTICAL[kind].map(new),
            chroma_offset: new(CHROMA_OFFSET[kind]),
            offset_index: new(OFFSET_INDEX[kind]),
            scale: SCALE[kind].map(new),
            scale_sign: SCALE_SIGN[kind].map(new),
        }
    }
}

/// Table 9-5.
const SAO_MERGE: [u8; 3] = [153, 153, 153];

/// Table 9-6.
const SAO_TYPE: [u8; 3] = [200, 185, 160];

/// Table 9-7.
const SPLIT: [[u8; 3]; 3] = [[139, 141, 157], [107, 139, 126], [107, 139, 126]];

/// Table 9-8.
const BYPASS: [u8; 3] = [154, 154, 154];

/// Table 9-9.
const SKIP: [[u8; 3]; 3] = [[154, 154, 154], [197, 185, 201], [197, 185, 201]];

/// Table 9-10.
const INTRA: [u8; 3] = [154, 149, 134];

/// Table 9-11.
const PARTITION: [[u8; 4]; 3] = [
    [184, 154, 154, 154],
    [154, 139, 154, 154],
    [154, 139, 154, 154],
];

/// Table 9-12.
const MOST_PROBABLE: [u8; 3] = [184, 154, 183];

/// Table 9-13.
const CHROMA_MODE: [u8; 3] = [63, 152, 152];

/// Table 9-14.
const ROOT: [u8; 3] = [154, 79, 79];

/// Table 9-15.
const MERGE: [u8; 3] = [154, 110, 154];

/// Table 9-16.
const MERGE_INDEX: [u8; 3] = [154, 122, 137];

/// Table 9-17.
const DIRECTION: [[u8; 5]; 3] = [
    [154, 154, 154, 154, 154],
    [95, 79, 63, 31, 31],
    [95, 79, 63, 31, 31],
];

/// Table 9-18.
const REFERENCE: [[u8; 2]; 3] = [[154, 154], [153, 153], [153, 153]];

/// Table 9-19.
const PREDICTOR: [u8; 3] = [154, 168, 168];

/// Table 9-20.
const SPLIT_TRANSFORM: [[u8; 3]; 3] = [[153, 138, 138], [124, 138, 94], [224, 167, 122]];

/// Table 9-21.
const LUMA: [[u8; 2]; 3] = [[111, 141], [153, 111], [153, 111]];

/// Table 9-22.
const CHROMA: [[u8; 5]; 3] = [
    [94, 138, 182, 154, 154],
    [149, 107, 167, 154, 154],
    [149, 92, 167, 154, 154],
];

/// Table 9-23.
const MOTION: [[u8; 2]; 3] = [[154, 154], [140, 198], [169, 198]];

/// Table 9-24.
const QP: [[u8; 2]; 3] = [[154, 154], [154, 154], [154, 154]];

/// Table 9-25.
const TRANSFORM_SKIP: [[u8; 2]; 3] = [[139, 139], [139, 139], [139, 139]];

/// Table 9-26.
const LAST_X: [[u8; 18]; 3] = [
    [
        110, 110, 124, 125, 140, 153, 125, 127, 140, 109, 111, 143, 127, 111, 79, 108, 123, 63,
    ],
    [
        125, 110, 94, 110, 95, 79, 125, 111, 110, 78, 110, 111, 111, 95, 94, 108, 123, 108,
    ],
    [
        125, 110, 124, 110, 95, 94, 125, 111, 111, 79, 125, 126, 111, 111, 79, 108, 123, 93,
    ],
];

/// The vertical prefix uses the same initialization (table 9-27).
const LAST_Y: [[u8; 18]; 3] = LAST_X;

/// Table 9-28.
const GROUP: [[u8; 4]; 3] = [
    [91, 171, 134, 141],
    [121, 140, 61, 154],
    [121, 140, 61, 154],
];

/// Table 9-29.
const SIGNIFICANT: [[u8; 44]; 3] = [
    [
        111, 111, 125, 110, 110, 94, 124, 108, 124, 107, 125, 141, 179, 153, 125, 107, 125, 141,
        179, 153, 125, 107, 125, 141, 179, 153, 125, 140, 139, 182, 182, 152, 136, 152, 136, 153,
        136, 139, 111, 136, 139, 111, 141, 111,
    ],
    [
        155, 154, 139, 153, 139, 123, 123, 63, 153, 166, 183, 140, 136, 153, 154, 166, 183, 140,
        136, 153, 154, 166, 183, 140, 136, 153, 154, 170, 153, 123, 123, 107, 121, 107, 121, 167,
        151, 183, 140, 151, 183, 140, 140, 140,
    ],
    [
        170, 154, 139, 153, 139, 123, 123, 63, 124, 166, 183, 140, 136, 153, 154, 166, 183, 140,
        136, 153, 154, 166, 183, 140, 136, 153, 154, 170, 153, 138, 138, 122, 121, 122, 121, 167,
        151, 183, 140, 151, 183, 140, 140, 140,
    ],
];

/// Table 9-30.
const GREATER_ONE: [[u8; 24]; 3] = [
    [
        140, 92, 137, 138, 140, 152, 138, 139, 153, 74, 149, 92, 139, 107, 122, 152, 140, 179, 166,
        182, 140, 227, 122, 197,
    ],
    [
        154, 196, 196, 167, 154, 152, 167, 182, 182, 134, 149, 136, 153, 121, 136, 137, 169, 194,
        166, 167, 154, 167, 137, 182,
    ],
    [
        154, 196, 167, 167, 154, 152, 167, 182, 182, 134, 149, 136, 153, 121, 136, 122, 169, 208,
        166, 167, 154, 152, 167, 182,
    ],
];

/// Table 9-31.
const GREATER_TWO: [[u8; 6]; 3] = [
    [138, 153, 136, 167, 152, 152],
    [107, 167, 91, 122, 107, 167],
    [107, 167, 91, 107, 107, 167],
];

/// Table 9-32.
const RDPCM: [[u8; 2]; 3] = [[154, 154], [139, 139], [139, 139]];

/// Table 9-33.
const VERTICAL: [[u8; 2]; 3] = [[154, 154], [139, 139], [139, 139]];

/// Table 9-34.
const CHROMA_OFFSET: [u8; 3] = [154, 154, 154];

/// Table 9-35.
const OFFSET_INDEX: [u8; 3] = [154, 154, 154];

/// Table 9-36.
const SCALE: [[u8; 8]; 3] = [
    [154, 154, 154, 154, 154, 154, 154, 154],
    [154, 154, 154, 154, 154, 154, 154, 154],
    [154, 154, 154, 154, 154, 154, 154, 154],
];

/// Table 9-37.
const SCALE_SIGN: [[u8; 2]; 3] = [[154, 154], [154, 154], [154, 154]];
