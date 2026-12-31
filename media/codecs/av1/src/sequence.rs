//! What holds for all frames up to the next sequence header that differs.

use alloc::vec::Vec;
use core::ops::{BitAnd, Shl};

use media_picture::{Color, Format, Layout, Range, Siting};

use crate::bits::Bits;
use crate::{Error, Kind, Units};

/// What is signaled about color before the chroma layout in `color_config`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColorDescription {
    /// Primaries, transfer characteristics and matrix coefficients. `None` means the three numbers
    /// were absent, which a container may treat differently from an explicit `[2, 2, 2]`.
    pub numbers: Option<[u8; 3]>,

    /// Whether black to white uses the full range of sample values.
    pub is_full: bool,
}

/// A container may need just the color fields, even in a header that cannot be used for decoding.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// Check the sequence and retain all operating points.
    Decode,

    /// Follow the syntax as far as the color range without validating unrelated values.
    Inspect,
}

impl Units<'_> {
    /// What the first remaining sequence header says about color, or `None` if there is no such header.
    /// Stops after the range, ignoring the rest of that header and all later units. This is for
    /// container metadata. Use [`Headers::read`](crate::Headers::read) to check a header for decoding.
    ///
    /// # Errors
    ///
    /// If a unit cannot be taken apart before reaching the header, or its color fields cannot be read.
    pub fn colors(self) -> Result<Option<ColorDescription>, Error> {
        for unit in self {
            let unit = unit?;
            if unit.kind == Kind::Sequence {
                let mut bits = Bits::new(unit.body);
                let (_, description) = Sequence::prefix(&mut bits, Purpose::Inspect)?;
                return Ok(Some(description));
            }
        }
        Ok(None)
    }
}

/// What a sequence header says (`sequence_header_obu`, section 5.5). Each keyframe that a decoder can start with comes
/// after one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the format has these switches, all independent"
)]
pub struct Sequence {
    /// Which bits and layouts are allowed (`seq_profile`): 0 (Main), 1 (High) or 2 (Professional).
    pub profile: u8,

    /// Whether there is only one frame, as in an AVIF image (`still_picture`).
    pub is_still: bool,

    /// Whether the headers leave out what such an image doesn't need (`reduced_still_picture_header`).
    pub is_reduced: bool,

    /// How long the frames are shown, if it says so. Files say it in their own way, which counts for them.
    pub timing: Option<Timing>,

    /// How the times are written at which a frame is decoded and shown.
    pub(crate) model: Option<Model>,

    /// Whether each operating point can specify its initial display delay.
    pub(crate) has_initial_delay: bool,

    /// Which layers there are to choose from, the best choice first. There is at least one.
    pub points: Vec<Point>,

    /// How many bits a width takes in a frame header.
    pub(crate) width_bits: u8,

    /// How many bits a height takes in a frame header.
    pub(crate) height_bits: u8,

    /// The width of the largest frame, and of each that doesn't say another one (`max_frame_width_minus_1` plus 1).
    pub width: u32,

    /// The height of the largest frame, and of each that doesn't say another one (`max_frame_height_minus_1` plus 1).
    pub height: u32,

    /// How the numbers of frames are written, if frames have them.
    pub(crate) ids: Option<Ids>,

    /// Whether superblocks have 128x128 samples instead of 64x64 (`use_128x128_superblock`).
    pub has_large_blocks: bool,

    /// Whether blocks can be predicted from samples filtered recursively (`enable_filter_intra`).
    pub has_filter_intra: bool,

    /// Whether the samples around a block are filtered before it is predicted from them (`enable_intra_edge_filter`).
    pub has_intra_edge_filter: bool,

    /// Whether a prediction from another frame can be mixed with one from the same (`enable_interintra_compound`).
    pub has_inter_intra: bool,

    /// Whether two predictions can be mixed by a mask (`enable_masked_compound`).
    pub has_masked_compound: bool,

    /// Whether blocks can be warped (`enable_warped_motion`).
    pub has_warped_motion: bool,

    /// Whether blocks can have one filter for each direction (`enable_dual_filter`).
    pub has_dual_filter: bool,

    /// Whether two predictions can be weighted by how far away their frames are (`enable_jnt_comp`).
    pub has_distance_weights: bool,

    /// Whether motion can be predicted from that of other frames (`enable_ref_frame_mvs`).
    pub has_projected_motion: bool,

    /// Whether all frames have the tools for computer graphics or none has them (`seq_force_screen_content_tools`).
    /// `None` if each frame says it.
    pub has_screen_content_tools: Option<bool>,

    /// Whether all of the frames with those tools move blocks by whole samples only, or none does
    /// (`seq_force_integer_mv`). `None` if each frame says it.
    pub has_integer_motion: Option<bool>,

    /// How many bits of its place in the order of showing each frame has (`OrderHintBits`): 1 to 8, or 0 if they don't
    /// say it.
    pub order_hint_bits: u8,

    /// Whether frames can be coded with a smaller width (`enable_superres`).
    pub has_superres: bool,

    /// Whether frames can have the filter against ringing (`enable_cdef`).
    pub has_cdef: bool,

    /// Whether frames can have the filter that brings lost details back (`enable_restoration`).
    pub has_restoration: bool,

    /// The bits of each sample (`BitDepth`): 8, 10 or 12.
    pub bits: u8,

    /// Which planes there are, and how large the color planes are.
    pub layout: Layout,

    /// Where the samples of color are between those of brightness (`chroma_sample_position`).
    pub siting: Siting,

    /// What colors the samples mean.
    pub color: Color,

    /// Whether frames can quantize the two color planes differently (`separate_uv_delta_q`).
    pub has_separate_chroma: bool,

    /// Whether frames can say what grain to add when they are shown (`film_grain_params_present`).
    pub has_grain: bool,
}

/// How long a frame is shown (`timing_info`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timing {
    /// How many units one tick of the clock takes (`num_units_in_display_tick`), never 0.
    pub tick: u32,

    /// How many units a second has (`time_scale`), never 0.
    pub scale: u32,

    /// How many ticks each frame is shown (`num_ticks_per_picture_minus_1` plus 1), if all are shown equally long.
    pub frame: Option<u32>,
}

/// How some numbers are written that say when to decode a frame (`decoder_model_info`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Model {
    /// How many units one tick of the clock takes that counts these times (`num_units_in_decoding_tick`).
    tick: u32,

    /// How many bits the fill of the buffer takes (`buffer_delay_length_minus_1` plus 1).
    delay_bits: u8,

    /// How many bits the time takes at which a frame leaves the buffer (`buffer_removal_time_length_minus_1` plus 1).
    pub(crate) removal_bits: u8,

    /// How many bits the time takes at which a frame is shown (`frame_presentation_time_length_minus_1` plus 1).
    pub(crate) presentation_bits: u8,
}

/// Some of the layers of a stream, which make sense without the others (an operating point).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Point {
    /// Which they are (`operating_point_idc`): the lowest 8 bits stand for the temporal ones, the lowest first, and the
    /// 4 after them for the spatial ones. 0 stands for everything there is.
    pub layers: u16,

    /// What a decoder needs to be capable of (`seq_level_idx`): 4 times the major number minus 2, plus the minor
    /// number. Level 5.1 is 13, and 31 means that there is no limit.
    pub level: u8,

    /// Whether the limit of the bitrate is the higher one of the level (`seq_tier`).
    pub is_high_tier: bool,

    /// Whether frames say when they leave the buffer (`decoder_model_present_for_this_op`).
    pub(crate) has_model: bool,

    /// How many frames have to be decoded before the first is shown, so that none comes too late
    /// (`initial_display_delay_minus_1` plus 1), if it says so.
    pub delay: Option<u8>,
}

/// How the numbers of frames are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ids {
    /// How many bits such a number takes (`idLen`), at most 16.
    pub(crate) bits: u8,

    /// How many bits the difference to such a number takes (`delta_frame_id_length_minus_2` plus 2).
    pub(crate) difference_bits: u8,
}

impl Sequence {
    /// Reads the body of the unit.
    pub(crate) fn read(body: &[u8]) -> Result<Self, Error> {
        let mut bits = Bits::new(body);
        let (mut sequence, _) = Self::prefix(&mut bits, Purpose::Decode)?;
        sequence.has_grain = bits.flag()?;
        bits.finish()?;
        Ok(sequence)
    }

    /// Reads through the color configuration. Only decoding needs a complete sequence.
    fn prefix(bits: &mut Bits<'_>, purpose: Purpose) -> Result<(Self, ColorDescription), Error> {
        let profile = bits.byte(3)?;
        if purpose == Purpose::Decode && profile > 2 {
            return Err(Error::Value("seq_profile"));
        }
        let is_still = bits.flag()?;
        let is_reduced = bits.flag()?;
        if purpose == Purpose::Decode && is_reduced && !is_still {
            return Err(Error::Value("reduced_still_picture_header"));
        }
        let mut timing = None;
        let mut model = None;
        let mut has_initial_delay = false;
        let points = if is_reduced {
            let level = bits.byte(5)?;
            if purpose == Purpose::Decode {
                [Point::only(level)].into()
            } else {
                Vec::new()
            }
        } else {
            if bits.flag()? {
                timing = Some(Timing::read(bits, purpose)?);
                model = bits
                    .flag()?
                    .then(|| Model::read(bits, purpose))
                    .transpose()?;
            }
            has_initial_delay = bits.flag()?;
            Point::read_all(bits, model.as_ref(), has_initial_delay, purpose)?
        };
        let width_bits = bits.byte(4)? + 1;
        let height_bits = bits.byte(4)? + 1;
        let mut sequence = Self {
            profile,
            is_still,
            is_reduced,
            timing,
            model,
            has_initial_delay,
            points,
            width_bits,
            height_bits,
            width: bits.take(width_bits.into())? + 1,
            height: bits.take(height_bits.into())? + 1,
            ids: Ids::read(bits, is_reduced, purpose)?,
            has_large_blocks: bits.flag()?,
            has_filter_intra: bits.flag()?,
            has_intra_edge_filter: bits.flag()?,
            has_inter_intra: false,
            has_masked_compound: false,
            has_warped_motion: false,
            has_dual_filter: false,
            has_distance_weights: false,
            has_projected_motion: false,
            has_screen_content_tools: None,
            has_integer_motion: None,
            order_hint_bits: 0,
            has_superres: false,
            has_cdef: false,
            has_restoration: false,
            bits: 8,
            layout: Layout::Gray,
            siting: Siting::Unspecified,
            color: Color::UNKNOWN,
            has_separate_chroma: false,
            has_grain: false,
        };
        if !is_reduced {
            sequence.read_tools(bits)?;
        }
        sequence.has_superres = bits.flag()?;
        sequence.has_cdef = bits.flag()?;
        sequence.has_restoration = bits.flag()?;
        let description = sequence.read_colors(bits, purpose)?;
        Ok((sequence, description))
    }

    /// Reads which tools there are for frames that depend on others.
    fn read_tools(&mut self, bits: &mut Bits<'_>) -> Result<(), Error> {
        self.has_inter_intra = bits.flag()?;
        self.has_masked_compound = bits.flag()?;
        self.has_warped_motion = bits.flag()?;
        self.has_dual_filter = bits.flag()?;
        let has_order = bits.flag()?;
        if has_order {
            self.has_distance_weights = bits.flag()?;
            self.has_projected_motion = bits.flag()?;
        }
        let is_chosen = bits.flag()?;
        self.has_screen_content_tools = (!is_chosen).then(|| bits.flag()).transpose()?;
        if self.has_screen_content_tools != Some(false) {
            let is_chosen = bits.flag()?;
            self.has_integer_motion = (!is_chosen).then(|| bits.flag()).transpose()?;
        }
        if has_order {
            self.order_hint_bits = bits.byte(3)? + 1;
        }
        Ok(())
    }

    /// Reads what the samples mean (`color_config`).
    fn read_colors(
        &mut self,
        bits: &mut Bits<'_>,
        purpose: Purpose,
    ) -> Result<ColorDescription, Error> {
        let has_more_bits = bits.flag()?;
        self.bits = if self.profile == 2 && has_more_bits && bits.flag()? {
            12
        } else if has_more_bits {
            10
        } else {
            8
        };
        let is_gray = self.profile != 1 && bits.flag()?;
        let is_described = bits.flag()?;
        if is_described {
            self.color.primaries = bits.byte(8)?;
            self.color.transfer = bits.byte(8)?;
            self.color.matrix = bits.byte(8)?;
        }
        let Color {
            primaries,
            transfer,
            matrix,
            ..
        } = self.color;
        let is_srgb = !is_gray && (primaries, transfer, matrix) == (1, 13, 0);
        self.color.range = if is_srgb || bits.flag()? {
            Range::Full
        } else {
            Range::Limited
        };
        let description = ColorDescription {
            numbers: is_described.then_some([primaries, transfer, matrix]),
            is_full: self.color.range == Range::Full,
        };
        if purpose == Purpose::Inspect || is_gray {
            // Numbers for red, green and blue have no use here, but don't harm either, though the standard forbids them.
            return Ok(description);
        }
        self.layout = if self.profile == 0 {
            Layout::Yuv420
        } else if self.profile == 1 {
            Layout::Yuv444
        } else if self.bits < 12 {
            Layout::Yuv422
        } else if is_srgb || !bits.flag()? {
            Layout::Yuv444
        } else if bits.flag()? {
            Layout::Yuv420
        } else {
            Layout::Yuv422
        };
        if matrix == 0 && self.layout != Layout::Yuv444 {
            return Err(Error::Value("matrix_coefficients"));
        }
        if self.layout == Layout::Yuv420 {
            self.siting = match bits.byte(2)? {
                1 => Siting::Left,
                2 => Siting::TopLeft,
                _ => Siting::Unspecified,
            };
        }
        self.has_separate_chroma = bits.flag()?;
        Ok(description)
    }

    /// What its pictures look like if a frame doesn't say another size.
    #[must_use]
    pub fn format(&self) -> Format {
        let mut format = Format::new(self.width, self.height, self.layout, self.bits);
        format.siting = self.siting;
        format.color = self.color;
        format
    }

    /// Whether there is nothing but brightness.
    pub(crate) fn is_gray(&self) -> bool {
        self.layout == Layout::Gray
    }

    /// How much later `a` is shown than `b`, of which only the lowest bits are known (`get_relative_dist`). It is 0 if
    /// frames don't say when they are shown.
    pub(crate) fn distance(&self, a: u8, b: u8) -> i16 {
        let Some(sign) = self
            .order_hint_bits
            .checked_sub(1)
            .map(|bit| 1_i16.shl(bit))
        else {
            return 0;
        };
        let difference = i16::from(a) - i16::from(b);
        difference.bitand(sign - 1) - difference.bitand(sign)
    }
}

impl Timing {
    fn read(bits: &mut Bits<'_>, purpose: Purpose) -> Result<Self, Error> {
        let tick = bits.take(32)?;
        let scale = bits.take(32)?;
        if purpose == Purpose::Decode && tick == 0 {
            return Err(Error::Value("num_units_in_display_tick"));
        }
        if purpose == Purpose::Decode && scale == 0 {
            return Err(Error::Value("time_scale"));
        }
        let mut frame = None;
        if bits.flag()? {
            let ticks = bits.number()?.checked_add(1);
            frame = Some(ticks.ok_or(Error::Value("num_ticks_per_picture_minus_1"))?);
        }
        Ok(Self { tick, scale, frame })
    }
}

impl Model {
    fn read(bits: &mut Bits<'_>, purpose: Purpose) -> Result<Self, Error> {
        let delay_bits = bits.byte(5)? + 1;
        let tick = bits.take(32)?;
        if purpose == Purpose::Decode && tick == 0 {
            return Err(Error::Value("num_units_in_decoding_tick"));
        }
        Ok(Self {
            tick,
            delay_bits,
            removal_bits: bits.byte(5)? + 1,
            presentation_bits: bits.byte(5)? + 1,
        })
    }
}

impl Point {
    /// The one that a still image with short headers has.
    const fn only(level: u8) -> Self {
        Self {
            layers: 0,
            level,
            is_high_tier: false,
            has_model: false,
            delay: None,
        }
    }

    /// Reads all of them.
    fn read_all(
        bits: &mut Bits<'_>,
        model: Option<&Model>,
        has_delay: bool,
        purpose: Purpose,
    ) -> Result<Vec<Self>, Error> {
        let count = bits.byte(5)? + 1;
        let mut points = Vec::<Self>::new();
        for _ in 0..count {
            let point = Self::read(bits, model, has_delay)?;
            if purpose == Purpose::Inspect {
                continue;
            }
            if points.iter().any(|other| other.layers == point.layers) {
                return Err(Error::Value("operating_point_idc"));
            }
            points.push(point);
        }
        Ok(points)
    }

    fn read(bits: &mut Bits<'_>, model: Option<&Model>, has_delay: bool) -> Result<Self, Error> {
        let mut point = Self::only(0);
        point.layers = bits.short(12)?;
        point.level = bits.byte(5)?;
        point.is_high_tier = point.level > 7 && bits.flag()?;
        if let Some(model) = model {
            point.has_model = bits.flag()?;
            if point.has_model {
                // How full the buffer is (`operating_parameters_info`). Two headers mean the same even if this differs.
                bits.take(model.delay_bits.into())?;
                bits.take(model.delay_bits.into())?;
                bits.flag()?;
            }
        }
        if has_delay && bits.flag()? {
            point.delay = Some(bits.byte(4)? + 1);
        }
        Ok(point)
    }
}

impl Ids {
    fn read(
        bits: &mut Bits<'_>,
        is_reduced: bool,
        purpose: Purpose,
    ) -> Result<Option<Self>, Error> {
        if is_reduced || !bits.flag()? {
            return Ok(None);
        }
        let difference_bits = bits.byte(4)? + 2;
        let bits = difference_bits + bits.byte(3)? + 1;
        if purpose == Purpose::Decode && bits > 16 {
            return Err(Error::Value("additional_frame_id_length_minus_1"));
        }
        Ok(Some(Self {
            bits,
            difference_bits,
        }))
    }
}
