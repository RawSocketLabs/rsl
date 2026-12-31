//! Sequence and picture parameter sets and the header of the one slice of a picture.

use alloc::vec::Vec;

use media_picture::{Color, Format, Layout, Range, Siting};

use super::EncodeError;
use super::output::Output;
use crate::{SequenceSet, Timing};

/// The track configuration and the limits for each picture.
pub(super) struct Headers {
    /// One SPS and one PPS, in an AVC decoder configuration record.
    pub(super) setup: Vec<u8>,

    /// Macroblocks across and down, including the part cropped away.
    pub(super) across: u32,
    pub(super) down: u32,

    /// Most bytes of slice data per picture, including the unit header and escapes.
    pub(super) bytes: usize,
}

/// Profile and compatibility byte for Constrained Baseline (A.2.1.1).
const PROFILE: [u8; 2] = [66, 0xc0];

/// Table A-1. Level, macroblocks per second, macroblocks per frame,
/// maximum VCL kbit/s and minimum compression ratio. Skip level 1b.
const LEVELS: &[(u8, u32, u32, u32, u32)] = &[
    (10, 1_485, 99, 64, 2),
    (11, 3_000, 396, 192, 2),
    (12, 6_000, 396, 384, 2),
    (13, 11_880, 396, 768, 2),
    (20, 11_880, 396, 2_000, 2),
    (21, 19_800, 792, 4_000, 2),
    (22, 20_250, 1_620, 4_000, 2),
    (30, 40_500, 1_620, 10_000, 2),
    (31, 108_000, 3_600, 14_000, 4),
    (32, 216_000, 5_120, 20_000, 4),
    (40, 245_760, 8_192, 20_000, 4),
    (41, 245_760, 8_192, 50_000, 2),
    (42, 522_240, 8_704, 50_000, 2),
    (50, 589_824, 22_080, 135_000, 2),
    (51, 983_040, 36_864, 240_000, 2),
    (52, 2_073_600, 36_864, 240_000, 2),
    (60, 4_177_920, 139_264, 240_000, 2),
    (61, 8_355_840, 139_264, 480_000, 2),
    (62, 16_711_680, 139_264, 800_000, 2),
];

impl Timing {
    /// Two clock ticks per progressive picture (E.2.1).
    fn fixed((n, d): (u32, u32)) -> Result<Self, EncodeError> {
        let (mut a, mut b) = (n, d);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let (n, d) = (n / a, d / a);

        // Reduce the ratio of clock ticks to frames as well. Only an
        // even denominator can cancel the two ticks per frame.
        let (scale, units) = if d.is_multiple_of(2) {
            (n, d / 2)
        } else {
            (n.checked_mul(2).ok_or(EncodeError::Rate)?, d)
        };
        Ok(Self {
            scale,
            units,
            is_fixed: true,
        })
    }
}

impl Headers {
    pub(super) fn new(format: Format, rate: (u32, u32), fixed: bool) -> Result<Self, EncodeError> {
        if format.layout != Layout::Yuv420
            || format.luma_bits != 8
            || format.chroma_bits != 8
            || [format.width, format.height]
                .iter()
                .any(|&n| n == 0 || n % 2 != 0)
        {
            return Err(EncodeError::Format);
        }
        if !Self::color(format.color) {
            return Err(EncodeError::Color);
        }
        let across = format.width.div_ceil(16);
        let down = format.height.div_ceil(16);
        SequenceSet::check_size(across, down).map_err(|_| EncodeError::Level)?;
        let (n, d) = rate;
        if n == 0 || d == 0 {
            return Err(EncodeError::Rate);
        }
        let timing = fixed.then(|| Timing::fixed(rate)).transpose()?;
        let (level, bytes) = Self::level(across, down, n, d)?;
        let mut headers = Self {
            setup: Vec::new(),
            across,
            down,
            bytes,
        };
        headers.write(format, level, timing)?;

        // Allow both parameter sets in band (A.3.1 c, d). The avcC
        // wrapper adds six initial bytes, a PPS count and two u16 sizes.
        let sets = headers.setup.len() - 11;
        headers.bytes = bytes
            .checked_sub(sets)
            .filter(|&n| n != 0)
            .ok_or(EncodeError::Level)?;
        Ok(headers)
    }

    /// Annex E forbids reserved values and some combinations of matrix, subsampling and depth.
    fn color(c: Color) -> bool {
        matches!(c.primaries, 1 | 2 | 4..=12 | 22)
            && matches!(c.transfer, 1 | 2 | 4..=18)
            && matches!(c.matrix, 1 | 2 | 4..=15)
            && !(c.primaries == 2 && matches!(c.matrix, 12 | 13))
            && !(c.range == Range::Full && matches!(c.transfer, 16 | 18))
    }

    /// Keep enough room for at least 20 bytes per macroblock where possible.
    /// Every frame fits both the first and subsequent access unit size bounds of
    /// A.3.1 and its share of `MaxBR`. `MaxCPB` is at least a second of `MaxBR`.
    fn level(across: u32, down: u32, n: u32, d: u32) -> Result<(u8, usize), EncodeError> {
        let count = u64::from(across * down);
        let longer = across.max(down);
        let (n, d) = (u64::from(n), u64::from(d));
        let mut best = None;
        for &(id, per_second, per_frame, kbps, ratio) in LEVELS {
            let fps = if id >= 60 { 300 } else { 172 };
            let mbs = u64::from(per_second);
            if longer * longer > 8 * per_frame
                || count > u64::from(per_frame)
                || n > fps * d
                || count * n > mbs * d
            {
                continue;
            }
            let first = 384 * (count * fps).max(mbs) / (fps * u64::from(ratio));
            let share = 125 * u64::from(kbps) * d.min(n) / n;
            let bytes = first.min(share);
            best = Some((id, usize::try_from(bytes).map_err(|_| EncodeError::Level)?));

            // Some decoders stop at 5.2. Spend fewer bytes per picture
            // before requiring level 6 just for the preferred margin.
            if id == 52 || bytes >= 20 * count + 64 {
                break;
            }
        }
        best.ok_or(EncodeError::Level)
    }

    fn write(
        &mut self,
        format: Format,
        level: u8,
        timing: Option<Timing>,
    ) -> Result<(), EncodeError> {
        let [profile, flags] = PROFILE;
        let mut out = Output::default();
        out.reserve(128)?;
        out.put(profile.into(), 8);
        out.put(flags.into(), 8);
        out.put(level.into(), 8);
        out.ue(0); // seq_parameter_set_id
        out.ue(0); // four-bit frame_num
        out.ue(2); // output order is decoding order
        out.ue(1); // max_num_ref_frames
        out.flag(false); // no gaps
        out.ue(self.across - 1);
        out.ue(self.down - 1);
        out.flag(true); // frame_mbs_only_flag
        out.flag(true); // direct_8x8_inference_flag
        let right = (16 * self.across - format.width) / 2;
        let bottom = (16 * self.down - format.height) / 2;
        out.flag(right + bottom != 0);
        if right + bottom != 0 {
            for n in [0, right, 0, bottom] {
                out.ue(n);
            }
        }
        out.flag(true);
        out.usability(format, timing);
        out.finish();

        // Four-byte sizes in samples, one sequence set and one picture set.
        self.setup.try_reserve(256)?;
        self.setup.extend([1, profile, flags, level, 0xff, 0xe1]);
        out.parameter(0x67, &mut self.setup);
        self.setup.push(1);
        out.clear();
        out.ue(0); // pic_parameter_set_id
        out.ue(0); // seq_parameter_set_id
        out.flag(false); // CAVLC
        out.flag(false); // bottom_field_pic_order_in_frame_present_flag
        out.ue(0); // one slice group
        out.ue(0); // one reference in list 0
        out.ue(0); // and in list 1
        out.put(0, 3); // no weighted prediction
        out.se(0); // initial QP = 26
        out.se(0);
        out.se(0); // chroma_qp_index_offset
        out.flag(true); // deblocking_filter_control_present_flag
        out.flag(false); // constrained_intra_pred_flag
        out.flag(false); // redundant_pic_cnt_present_flag
        out.finish();
        out.parameter(0x68, &mut self.setup);
        Ok(())
    }
}

impl Output {
    /// Video usability information (annex E). No picture reordering or extra buffering.
    fn usability(&mut self, format: Format, timing: Option<Timing>) {
        self.flag(false); // aspect_ratio_info_present_flag
        self.flag(false); // overscan_info_present_flag
        self.flag(true);
        self.put(5, 3); // unspecified video format
        self.flag(format.color.range == Range::Full);
        self.flag(true);
        for n in [
            format.color.primaries,
            format.color.transfer,
            format.color.matrix,
        ] {
            self.put(n.into(), 8);
        }
        let siting = match format.siting {
            Siting::Unspecified => None,
            Siting::Left => Some(0),
            Siting::Center => Some(1),
            Siting::TopLeft => Some(2),
            Siting::Top => Some(3),
            Siting::BottomLeft => Some(4),
            Siting::Bottom => Some(5),
        };
        self.flag(siting.is_some());
        if let Some(n) = siting {
            self.ue(n);
            self.ue(n);
        }
        self.flag(timing.is_some());
        if let Some(timing) = timing {
            self.put(timing.units, 32);
            self.put(timing.scale, 32);
            self.flag(timing.is_fixed);
        }
        self.put(0, 3); // neither HRD, no pic_struct
        self.flag(true); // bitstream_restriction_flag
        self.flag(true); // edge extension for fractional motion
        self.ue(0); // no additional picture or macroblock size limits
        self.ue(0);
        self.ue(10); // horizontal and vertical motion limits
        self.ue(10);
        self.ue(0); // max_num_reorder_frames
        self.ue(1); // max_dec_frame_buffering
    }

    fn parameter(&self, header: u8, setup: &mut Vec<u8>) {
        let at = setup.len();
        setup.extend([0, 0]);
        self.append(header, setup);
        let len = u16::try_from(setup.len() - at - 2).expect("fixed parameter set under 128 bytes");
        setup[at..at + 2].copy_from_slice(&len.to_be_bytes());
    }

    /// Section 7.3.3. Change the ID of consecutive IDR pictures.
    pub(super) fn slice(&mut self, id: bool, number: u32, qp: u8) {
        self.ue(0); // first macroblock
        self.ue(if number == 0 { 7 } else { 5 }); // all I or all P
        self.ue(0); // pic_parameter_set_id
        self.put(number % 16, 4); // frame_num
        if number == 0 {
            self.ue(u32::from(id));
            self.flag(false); // keep earlier output
            self.flag(false); // no long-term reference
        } else {
            self.flag(false); // use the default reference count
            self.flag(false); // no list modification
            self.flag(false); // sliding-window marking
        }
        self.se(i32::from(qp) - 26);
        self.ue(1); // deblocking off
    }
}
