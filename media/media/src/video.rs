//! Encode the displayed pictures of one track in presentation order.

mod decode;
mod encoder;
mod output;
mod resize;
mod timeline;

use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::NonZeroU32;
use std::path::Path;

use media_isobmff::Code;
use media_matroska::{Block, Id, Shape, Track as MatroskaTrack};
use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Siting};
use media_types::{Packing, Payload};

use self::decode::{Decoding, Ready, Shown};
use self::encoder::{Encoder, Target};
use self::output::Index;
use self::timeline::Timeline;
use crate::input::Input;
use crate::origin::Spool;
use crate::plan::Prepared;
use crate::remux::{Remuxed, movie_losses};
use crate::scan::Scan;
use crate::splice::lane::Lane;
use crate::splice::{Companions, FromMatroska, Header, Splice};
use crate::thumbnail::View;
use crate::{
    Action, Codec, Container, Error, ErrorKind, Kind, Plan, Refusal, Selection, Source, Stored,
    Track,
};

/// Encode one video track into an MP4 or Matroska file. The default is
/// video only. Use [`Self::copy_audio`] for sound.
/// See [`Source::h264`] and [`Selection::h264`].
///
/// Planning decodes the video and stores the encoded samples in an anonymous
/// temporary file in the same default directory as [`crate::spool`]. A plan can be inspected, cloned and written more than once.
/// Its last owner releases the temporary file.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let input = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clips/talk.mp4");
/// let source = media::open(input)?;
/// let plan = source.keep([0]).h264().quantizer(26).key_interval(60)
///     .plan_as(media::Container::Matroska)?;
/// assert_eq!(plan.result().tracks().len(), 1);
/// plan.write(std::io::sink())?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it is planned"]
pub struct H264<'a>(Video<'a>);

impl<'a> H264<'a> {
    pub(crate) const fn new(selection: Selection<'a>) -> Self {
        Self(Video::new(selection, Target::H264, 26))
    }

    /// Request a luma quantizer from 0 to 51, by default 26. Smaller
    /// numbers keep more detail. Even zero is lossy. The encoder can
    /// increase this to stay within its declared level.
    pub const fn quantizer(mut self, qp: u8) -> Self {
        self.0.qp = qp;
        self
    }

    /// Limit the width without enlarging the picture. For a reduction,
    /// round the width down to an even number and use the nearest positive
    /// even height that fits the source, rounding ties up. The limit must
    /// be at least two. A picture already within it keeps its dimensions,
    /// which must then both be even.
    ///
    /// Area averaging respects chroma positions. An unspecified position
    /// is treated as left for sampling and stays unspecified in the file.
    /// Deeper samples round to 8 bits only after averaging.
    pub const fn width(mut self, most: u32) -> Self {
        self.0.width = Some(most);
        self
    }

    /// At most this many pictures per group, by default 60. Use one to
    /// make every picture independently decodable. See [`media_h264::Encoder::key_interval`].
    pub const fn key_interval(mut self, pictures: u32) -> Self {
        self.0.interval = pictures;
        self
    }

    /// Copy all selected audio tracks to an unfragmented MP4 file.
    ///
    /// The video comes first, then sound in source order. For example,
    /// `source.keep([0, 2]).h264().copy_audio().plan("movie.mp4")?` keeps
    /// video 0 and sound 2. The same cut is applied to every track. Edits
    /// can hide parts of packets and preroll, as in [`Selection::plan`].
    /// Planning stores the audio with the video in temporary storage.
    ///
    /// Planning fails if no sound is selected or any selected audio track
    /// cannot be copied with its timing. Sound must be continuous and play
    /// once at normal speed, with an optional initial wait. For a delayed
    /// track a cut may retain up to 250 ms of hidden sound at the end so
    /// players can trim it correctly. See [`Plan::hidden`].
    /// Other types of tracks are omitted.
    /// This does not decode or verify the audio samples.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let input = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clips/talk.webm");
    /// let source = media::open(input)?;
    /// let job = source.h264().copy_audio();
    /// let plan = job.plan_as(media::Container::Mp4 { fragments: None })?;
    /// assert_eq!(plan.tracks(), [0, 1]);
    /// assert_eq!(plan.result().tracks()[1].setups[0].codec, media::Codec::Opus);
    /// plan.write(std::io::sink())?;
    /// # Ok(())
    /// # }
    /// ```
    pub const fn copy_audio(mut self) -> Self {
        self.0.copy_audio = true;
        self
    }

    /// Copy selected self-contained MP4 timed text (tx3g) tracks alongside
    /// the new video in an unfragmented MP4. The tracks share the video cut.
    ///
    /// Planning fails if a selected subtitle track cannot be copied with its timing.
    pub const fn copy_subtitles(mut self) -> Self {
        self.0.copy_subtitles = true;
        self
    }

    /// Prepare an MP4 or Matroska file. Nothing is written to
    /// the destination before [`Plan::run`].
    ///
    /// # Errors
    ///
    /// As for [`Self::plan_as`], or if the name is unknown or already taken.
    pub fn plan(&self, to: impl AsRef<Path>) -> Result<Plan, Error> {
        let to = to.as_ref();
        self.plan_as(Container::of_new(to)?)?.named(to)
    }

    /// Encode a single selected video track and plan the complete output.
    /// The source may contain H.264, HEVC, AV1 or VP9. Pictures must be
    /// progressive SDR 4:2:0 with square pixels. Output dimensions must
    /// be even after any reduction by [`Self::width`].
    /// Greater sample depths are rounded to 8 bits and reported in the plan.
    /// Samples outside the selection can still be decoded as references.
    /// If the video starts late, the file waits for its first picture.
    /// If the cut leaves too little of the first picture for an H.264
    /// level, unfragmented MP4 can play just that part with a separate
    /// edit and start the next picture with another keyframe. See
    /// [`Plan::hidden`] for the skipped interval. A player that ignores
    /// edits on a pipe can lose the first picture or play it for too long.
    /// Nonzero Matroska video codec delay, negative video timestamps and
    /// gaps between explicitly timed blocks are unsupported.
    ///
    /// # Errors
    ///
    /// If the selection has no video or several video tracks, the
    /// container, timing or format is unsupported, the video is damaged,
    /// or reading, temporary storage or encoding fails.
    pub fn plan_as(&self, to: Container) -> Result<Plan<Container>, Error> {
        self.0.plan_as(to)
    }
}

/// Encode one video track to AV1 Main in MP4, Matroska or `WebM`.
/// The default is video only. Use [`Self::copy_audio`] for sound.
/// See [`Source::av1`] and [`Selection::av1`].
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let input = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clips/talk.mp4");
/// let source = media::open(input)?;
/// let plan = source.av1().quantizer(90).key_interval(60)
///     .plan_as(media::Container::WebM)?;
/// assert_eq!(plan.result().tracks()[0].setups[0].codec, media::Codec::Av1);
/// plan.write(std::io::sink())?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it is planned"]
pub struct Av1<'a>(Video<'a>);

impl<'a> Av1<'a> {
    pub(crate) const fn new(selection: Selection<'a>) -> Self {
        Self(Video::new(selection, Target::Av1, 90))
    }

    /// Set the base quantizer index from 0 to 255. Larger indices usually
    /// produce smaller files. The default is 90. Zero keeps the samples
    /// passed to the encoder exactly, after any conversion to 8 bits.
    pub const fn quantizer(mut self, index: u8) -> Self {
        self.0.qp = index;
        self
    }

    /// Limit the width without enlarging the picture. The limit must be
    /// positive. Round the proportional height to the nearest pixel, at
    /// least one, rounding ties up. Both dimensions may be odd.
    /// Chroma positions and precision follow [`H264::width`].
    pub const fn width(mut self, most: u32) -> Self {
        self.0.width = Some(most);
        self
    }

    /// Start a new group at most every `pictures` pictures, by default 60.
    /// Zero and one make every picture independently decodable.
    pub const fn key_interval(mut self, pictures: u32) -> Self {
        self.0.interval = pictures;
        self
    }

    /// Keep all selected audio tracks in an unfragmented MP4. Uses the
    /// same cut, timing rules and temporary storage as [`H264::copy_audio`].
    pub const fn copy_audio(mut self) -> Self {
        self.0.copy_audio = true;
        self
    }

    /// Copy selected self-contained MP4 timed text (tx3g) tracks alongside
    /// the new video in an unfragmented MP4. The tracks share the video cut.
    ///
    /// Planning fails if a selected subtitle track cannot be copied with its timing.
    pub const fn copy_subtitles(mut self) -> Self {
        self.0.copy_subtitles = true;
        self
    }

    /// Prepare an MP4, Matroska or `WebM` file. [`Plan::run`] writes the result.
    ///
    /// # Errors
    /// As for [`Self::plan_as`], or if the name is unknown or already taken.
    pub fn plan(&self, to: impl AsRef<Path>) -> Result<Plan, Error> {
        let to = to.as_ref();
        self.plan_as(Container::of_new(to)?)?.named(to)
    }

    /// Encode displayed pictures and store the samples in an anonymous
    /// temporary file until the plan and its clones are dropped.
    /// H.264, HEVC, AV1 and VP9 input must be progressive SDR 4:2:0
    /// with square pixels. The dimensions may be odd. See
    /// [`media_av1::Encoder::new`] for the size and color limits.
    /// Deeper inputs are rounded to 8 bits and reported in [`Plan::caveats`].
    /// If both the chroma position and the transfer function are unspecified,
    /// the plan reports a BT.709 transfer assumption. This sets the color
    /// metadata without applying a transfer curve to the samples.
    /// A cut may decode earlier samples as references and starts with a
    /// new keyframe, even when the first picture is already on screen.
    ///
    /// # Errors
    /// If the selection has no video or several video tracks, the
    /// container, timing or format is unsupported, the video is damaged,
    /// or reading, temporary storage or encoding fails.
    pub fn plan_as(&self, to: Container) -> Result<Plan<Container>, Error> {
        self.0.plan_as(to)
    }
}

/// Options shared by the two video conversion builders.
#[derive(Clone, Debug)]
struct Video<'a> {
    /// Requested output codec.
    target: Target,

    /// Input tracks and optional time range.
    selection: Selection<'a>,

    /// Luma QP for H.264 or base quantizer index for AV1.
    qp: u8,

    /// Maximum output width in luma samples, if requested.
    width: Option<u32>,

    /// Maximum distance between independently decodable pictures.
    interval: u32,

    /// Keep selected audio packets alongside the new video.
    copy_audio: bool,

    /// Keep selected timed text packets alongside the new video.
    copy_subtitles: bool,
}

/// New samples in presentation order. Only a successful encode reaches the index.
struct Encoded<'a> {
    /// Display order and timing of the selected pictures.
    timeline: Timeline,

    /// Copied tracks to interleave with the newly encoded pictures.
    companions: Option<Companions<'a>>,

    /// Source of the track name and language.
    track: &'a Track,

    /// Destination format and fragment length, if any.
    to: Container,

    /// How the container says to display a decoded picture.
    view: View,

    /// Sample payloads accumulated during planning.
    file: BufWriter<File>,

    /// File offset for the next sample.
    offset: u64,

    /// Number of pictures actually encoded.
    count: usize,

    /// Effective first format, before resizing or depth reduction.
    original: Option<Format>,

    /// Had to supply a transfer function for unknown AV1 chroma siting.
    assumed_transfer: bool,

    /// Chosen by the first displayed picture.
    coding: Option<(Encoder, Index)>,

    /// Storage for one container sample, reused between pictures.
    sample: Vec<u8>,
}

impl<'a> Video<'a> {
    const fn new(selection: Selection<'a>, target: Target, qp: u8) -> Self {
        Self {
            target,
            selection,
            qp,
            width: None,
            interval: 60,
            copy_audio: false,
            copy_subtitles: false,
        }
    }

    fn plan_as(&self, to: Container) -> Result<Plan<Container>, Error> {
        let source = self.selection.source();
        self.prepare(source, to)
            .map_err(|kind| Error::new(Action::Convert, source.origin().name(), kind))
    }

    /// The first track is always the video, including for audio-first files.
    fn tracks(&self, source: &Source) -> Result<Vec<u32>, ErrorKind> {
        let selected = self.selection.indices()?;
        let of_kind = |kind| {
            selected
                .iter()
                .copied()
                .filter(move |&i| source.tracks()[i as usize].kind == kind)
        };
        let mut wanted: Vec<_> = of_kind(Kind::Video).collect();
        match wanted.len() {
            0 => return Err(ErrorKind::NoTrackOf(Kind::Video)),
            1 => {}
            _ => return Err(ErrorKind::SeveralVideos(wanted)),
        }
        if self.copy_audio && of_kind(Kind::Audio).next().is_none() {
            return Err(ErrorKind::NoSound);
        }
        if self.copy_subtitles && of_kind(Kind::Subtitle).next().is_none() {
            return Err(ErrorKind::NoTrackOf(Kind::Subtitle));
        }
        wanted.extend(
            selected
                .into_iter()
                .filter(|&i| match source.tracks()[i as usize].kind {
                    Kind::Audio => self.copy_audio,
                    Kind::Subtitle => self.copy_subtitles,
                    _ => false,
                }),
        );
        Ok(wanted)
    }

    /// Check selected subtitle references before the general source damage check.
    fn check_input(&self, source: &Source, track: u32, copied: &[u32]) -> Result<(), ErrorKind> {
        if self.copy_subtitles
            && let Stored::Mp4(stored) = source.stored()
        {
            for &i in copied
                .iter()
                .filter(|&&i| source.tracks()[i as usize].kind == Kind::Subtitle)
            {
                stored.clear_sample_count(i)?;
                for entry in &stored.tracks[i as usize].entries {
                    if entry.codec == Code(*b"tx3g") && !entry.self_contained {
                        let reason = if entry.external {
                            Refusal::External
                        } else {
                            Refusal::SubtitleReference
                        };
                        return Err(ErrorKind::refused(Some(i), reason));
                    }
                }
            }
        }
        if source.is_damaged() {
            return Err(ErrorKind::refused(Some(track), Refusal::DamagedVideo));
        }
        Ok(())
    }

    fn prepare(&self, source: &Source, to: Container) -> Result<Plan<Container>, ErrorKind> {
        self.target.supports(to)?;
        if self.width == Some(0) || (self.target == Target::H264 && self.width == Some(1)) {
            return Err(ErrorKind::refused(None, Refusal::VideoWidth));
        }
        if self.copy_audio && !matches!(to, Container::Mp4 { fragments: None }) {
            return Err(ErrorKind::AudioContainer);
        }
        if self.copy_subtitles
            && (!matches!(to, Container::Mp4 { fragments: None })
                || !matches!(source.stored(), Stored::Mp4(_)))
        {
            return Err(ErrorKind::SubtitleCopyContainer);
        }
        let wanted = self.tracks(source)?;
        let track = wanted[0];
        let copied = &wanted[1..];
        let index = track as usize;
        let refused = |reason: Refusal| ErrorKind::refused(Some(track), reason);
        if self.target == Target::H264 && self.qp > 51 {
            return Err(refused(media_h264::EncodeError::Quantizer.into()));
        }
        self.check_input(source, track, copied)?;
        let origin = source.origin();
        let mut input = Input::new(origin.open()?, source.size(), Scan::CHUNK);
        let mut facts = Vec::new();
        let mut layout;
        let mut caveats = Vec::new();
        let mut header = None;
        let bytes;
        let splice = match source.stored() {
            Stored::Mp4(stored) => {
                let mut splice = Splice::of_mp4(stored, source.tracks(), source.size());
                splice.inspect_hevc(stored, &[track], &mut input, &mut facts)?;
                if !copied.is_empty() {
                    let (file, moov) = Plan::moov(source, stored)?;
                    origin.check(&file)?;
                    bytes = moov;
                    let id = NonZeroU32::new(stored.tracks[index].id).ok_or(ErrorKind::Changed)?;
                    header = Some((
                        Header::Copied {
                            stored,
                            moov: &bytes,
                        },
                        id,
                    ));
                    caveats.extend(Plan::outside(source, stored));
                    caveats.extend(movie_losses(stored, &bytes));
                }
                splice
            }
            Stored::Matroska(stored) => {
                let selected = &stored.tracks[index];
                Self::display(selected, &mut input)?;
                let read = Input::new(origin.open()?, source.size(), Scan::CHUNK);
                let mut spans = Vec::new();
                let from = FromMatroska { source, stored };
                from.check_tracks(copied)?;
                layout = from.lay_out_with(&wanted, read, |block| {
                    Self::block(selected, block, &mut spans)
                })?;
                Self::durations(spans).map_err(refused)?;
                if layout.notes.first_damage().is_some() {
                    return Err(refused(Refusal::DamagedVideo));
                }
                if self.copy_audio {
                    let id = NonZeroU32::MIN.saturating_add(track);
                    header = Some((from.audio_header(&mut layout, copied, &mut caveats)?, id));
                }
                layout.splice(source)
            }
            _ => return Err(ErrorKind::OtherFormat(source.format())),
        };
        let cut = splice.asked(self.selection.range)?;
        let mut timeline = Timeline::new(&splice, track, cut, to)?;
        let companions = if let Some((header, id)) = header {
            if let Some(cut) = cut {
                let (range, to_end) = splice.range(cut, &wanted)?;
                timeline.range = Some(range);
                timeline.to_end = to_end;
            }
            Some(splice.companions(copied, cut, &header, id, timeline.delay, caveats)?)
        } else {
            None
        };
        self.encode(
            source,
            to,
            &splice.lane(index),
            timeline,
            companions,
            &mut input,
        )
    }

    fn encode<'s>(
        &self,
        source: &Source,
        to: Container,
        lane: &Lane<'s>,
        timeline: Timeline,
        companions: Option<Companions<'s>>,
        input: &mut Input<'_>,
    ) -> Result<Plan<Container>, ErrorKind> {
        let track = lane.described.index;
        let index = track as usize;
        let refused = |reason: Refusal| ErrorKind::refused(Some(track), reason);
        let number = lane.packets().next().ok_or(ErrorKind::NoFrames)?.setup;
        let description = lane
            .described
            .setups
            .get(number as usize)
            .ok_or_else(|| refused(Refusal::VideoSetups))?;
        if description.external {
            return Err(refused(Refusal::External));
        }
        match description.packing {
            Packing::Whole | Packing::Stripped(_) => {}
            Packing::Encrypted => return Err(refused(Refusal::Encrypted)),
            _ => return Err(refused(Refusal::Packed)),
        }
        let (view, mut decoder) =
            Self::decoder(source, index, number as usize, description).map_err(refused)?;
        let mut encoded = Encoded {
            timeline,
            companions,
            track: lane.described,
            to,
            view,
            file: BufWriter::new(tempfile::tempfile_in(Spool::folder())?),
            offset: 0,
            count: 0,
            coding: None,
            original: None,
            assumed_transfer: false,
            sample: Vec::new(),
        };
        let mut ready = Ready::default();
        for (position, packet) in lane.packets().enumerate() {
            if packet.setup != number {
                return Err(refused(Refusal::VideoSetups));
            }
            let bytes = packet.payload.stored_len();
            if bytes > Input::LARGEST_FRAME {
                return Err(refused(Refusal::LargeFrame { bytes }));
            }
            let raw = input.start_of(&packet.payload, bytes)?;
            let frame = description
                .packing
                .unpack(&raw)
                .ok_or_else(|| refused(Refusal::Packed))?;
            decoder
                .packet(position, &frame, &mut ready)
                .map_err(refused)?;
            for shown in ready.drain() {
                encoded.push(shown, self, input)?;
            }
        }
        decoder.finish(&mut ready).map_err(refused)?;
        for shown in ready.drain() {
            encoded.push(shown, self, input)?;
        }
        encoded.copy_before(input, None)?;
        source.origin().check(input.reading())?;
        encoded.finish(source)
    }

    /// RFC 9559 sections 5.1.4.1.28.1–3 and 18.10. The container
    /// retains `FlagInterlaced` as an element range. `FieldOrder` is ignored
    /// unless the flag is 1, which is itself unsupported.
    fn display(track: &MatroskaTrack, input: &mut Input<'_>) -> Result<(), ErrorKind> {
        let refused = || ErrorKind::refused(Some(track.index), Refusal::VideoDisplay);
        if track.timing.delay != 0 {
            return Err(ErrorKind::refused(Some(track.index), Refusal::VideoTiming));
        }
        if track.video.is_some_and(|video| {
            video.alpha_mode != 0 || video.projection.is_some_and(|p| p.shape != Shape::Flat)
        }) {
            return Err(refused());
        }
        for flag in track
            .other
            .iter()
            .filter(|e| matches!(e.id.get(), 0x9a | 0x53b8))
        {
            if flag.body.end.abs_diff(flag.body.start) > 8 {
                return Err(refused());
            }
            let bytes = input.get(flag.body.clone())?;
            let value = bytes.iter().fold(0_u64, |v, &b| (v << 8) | u64::from(b));
            if value != 0 && !(flag.id.get() == 0x9a && value == 2) {
                return Err(refused());
            }
        }
        Ok(())
    }

    /// Block additions can carry another picture. A lace has just one
    /// combined duration, which must agree with its individual frame times.
    fn block(
        track: &MatroskaTrack,
        block: &Block,
        spans: &mut Vec<(i64, u64)>,
    ) -> Result<(), ErrorKind> {
        if block.track != track.index {
            return Ok(());
        }
        let refused = |reason: Refusal| ErrorKind::refused(Some(track.index), reason);
        if block.other.iter().any(|e| e.id == Id::BLOCK_ADDITIONS) {
            return Err(refused(if track.codec == "V_VP9" {
                Refusal::Vp9Additions
            } else {
                Refusal::VideoAdditions
            }));
        }
        if block.discard.start != 0 || block.discard.end != 0 {
            return Err(refused(Refusal::VideoTiming));
        }

        // The remuxer can infer durations from successive timestamps.
        // Keep the original block endpoints until gaps have been checked.
        let start = block
            .pts
            .filter(|&at| at >= 0)
            .ok_or_else(|| refused(Refusal::VideoTiming))?;
        if block.duration == Some(0) {
            return Err(refused(Refusal::VideoTiming));
        }
        if !block.invisible {
            spans
                .try_reserve(1)
                .map_err(|_| refused(Refusal::TooManyFrames))?;
            spans.push((start, block.duration.unwrap_or(0)));
        }
        if let Some(duration) = block.duration {
            let frames = block.packets().count() as u64;
            if frames > 1
                && track.timing.frame.and_then(|t| t.checked_mul(frames)) != Some(duration)
            {
                return Err(refused(Refusal::VideoTiming));
            }
        }
        Ok(())
    }

    /// RFC 9559 section 5.1.3.5.3 permits a break after a block.
    /// Use presentation order, including the full duration of a lace.
    fn durations(mut spans: Vec<(i64, u64)>) -> Result<(), Refusal> {
        if spans.iter().any(|&(_, length)| length != 0) {
            spans.sort_unstable();
            for pair in spans.windows(2) {
                let (at, length) = pair[0];
                if length != 0 && at.checked_add_unsigned(length) != Some(pair[1].0) {
                    return Err(Refusal::VideoTiming);
                }
            }
        }
        Ok(())
    }

    fn decoder(
        source: &Source,
        index: usize,
        number: usize,
        description: &crate::Setup,
    ) -> Result<(View, Decoding), Refusal> {
        match source.stored() {
            Stored::Mp4(stored) => {
                let (view, entry) = View::flat_mp4(stored, index, number)?;
                let setup = match description.codec {
                    Codec::H264 => entry.get(Code::AVCC),
                    Codec::H265 => entry.get(Code::HVCC),
                    Codec::Av1 => entry.get(Code::AV1C),
                    _ => None,
                };
                Ok((view, Decoding::new(description, setup)?))
            }
            Stored::Matroska(stored) => {
                let track = &stored.tracks[index];
                let setup = track.setup();
                if setup.is_none() && track.private.is_some() {
                    return Err(Refusal::Packed);
                }
                let view = View::of_matroska(stored, index, setup.as_deref())?;
                Ok((view, Decoding::new(description, setup.as_deref())?))
            }
            _ => Err(Refusal::NoPictures),
        }
    }
}

impl Encoded<'_> {
    fn push(
        &mut self,
        shown: Shown,
        options: &Video<'_>,
        source: &mut Input<'_>,
    ) -> Result<(), ErrorKind> {
        let refused = |r: Refusal| ErrorKind::refused(Some(self.track.index), r);
        let Some(slot) = self
            .timeline
            .released(shown.packet, self.count)
            .map_err(refused)?
        else {
            return Ok(());
        };
        let mut format = self
            .view
            .for_encoding(shown.picture.format(), shown.pixels)
            .map_err(refused)?;
        if matches!(format.color.transfer, 16 | 18) {
            return Err(refused(Refusal::VideoHdr));
        }

        // AV1 section 6.4.2 requires the container to supply the transfer
        // function for CSP_UNKNOWN. Keep the sequence header in agreement.
        if options.target == Target::Av1
            && format.siting == Siting::Unspecified
            && format.color.transfer == Color::UNSPECIFIED
        {
            format.color.transfer = 1;
            self.assumed_transfer = true;
        }

        // Compare what we would signal at the original size and depth.
        // Resizing can make two different source formats look identical.
        if self.original.get_or_insert(format) != &format {
            return Err(refused(options.target.changed()));
        }
        let input =
            Self::samples(shown.picture, format, options.target, options.width).map_err(refused)?;
        let format = *input.format();
        if self.coding.is_none() {
            let encoder = options
                .target
                .start(&mut self.timeline, format, options.qp, options.interval)
                .map_err(refused)?;
            let index = Index::new(
                self.to,
                self.track,
                self.timeline.clock,
                if matches!(self.to, Container::Matroska | Container::WebM) {
                    Vec::new()
                } else {
                    self.timeline.edits()?
                },
                format,
                &encoder,
                self.companions.as_mut(),
            )?;
            self.coding = Some((encoder, index));
        }
        self.copy_before(source, Some(slot.at))?;
        let slot = self.timeline.stored(slot)?;
        let (encoder, index) = self.coding.as_mut().ok_or(ErrorKind::NoFrames)?;
        if self.timeline.restart(self.count) {
            encoder.request_keyframe();
        }
        let size = loop {
            let key = encoder.encode(&input, &mut self.sample).map_err(refused)?;
            let size = self.sample.len() as u64;
            let payload = Payload::contiguous(self.offset, size).ok_or(ErrorKind::TimeRange)?;
            if index.add(slot, key, payload)? {
                break size;
            }

            // The tentative picture is still in this buffer. The new
            // keyframe won't depend on any of its reconstructed samples.
            encoder.request_keyframe();
        };
        self.file.write_all(&self.sample)?;
        self.offset += size;
        self.count += 1;
        Ok(())
    }

    /// Keep the temporary file in playback order. Limit each read even
    /// when a packet covers many samples.
    fn copy_before(&mut self, input: &mut Input<'_>, at: Option<i64>) -> Result<(), ErrorKind> {
        let Some(companions) = &mut self.companions else {
            return Ok(());
        };
        let Some((_, Index::Mp4 { index, .. })) = &mut self.coding else {
            return Err(ErrorKind::NoFrames);
        };
        let before = at.map(|t| (t, self.timeline.clock));
        companions.add_before(index, before, |payload| {
            let start = self.offset;
            let bytes = payload.stored_len();
            let end = start.checked_add(bytes).ok_or(ErrorKind::TimeRange)?;
            for mut range in payload.ranges() {
                if range.end > input.len {
                    return Err(ErrorKind::Changed);
                }
                while range.start < range.end {
                    let until = range.start.saturating_add(256 << 10).min(range.end);
                    self.file.write_all(input.get(range.start..until)?)?;
                    range.start = until;
                }
            }
            self.offset = end;
            Payload::contiguous(start, bytes).ok_or(ErrorKind::TimeRange)
        })
    }

    /// Keep the decoder's frame when neither pixels nor metadata change.
    fn samples(
        picture: Picture,
        mut format: Format,
        target: Target,
        width: Option<u32>,
    ) -> Result<Picture, Refusal> {
        if format.layout != Layout::Yuv420
            || !(8..=16).contains(&format.luma_bits)
            || !(8..=16).contains(&format.chroma_bits)
        {
            return Err(target.unsupported());
        }
        if let Some(width) = width.filter(|&w| w < format.width) {
            return resize::reduce(&picture, format, target, width);
        }
        if matches!(&picture, Picture::Eight(frame) if frame.format() == &format) {
            return Ok(picture);
        }
        format.luma_bits = 8;
        format.chroma_bits = 8;
        let mut output = Frame::<u8>::new(format, Edges::default(), decode::MOST)?;
        for i in 0..3 {
            let mut plane = output.stored_mut(i);
            match &picture {
                Picture::Eight(frame) => {
                    for (a, b) in plane.rows_mut().zip(frame.plane(i).rows()) {
                        a.copy_from_slice(b);
                    }
                }
                Picture::Sixteen(frame) => {
                    let bits = frame.format().bits(i);
                    let scale = resize::precision(bits, format.color.range);
                    for (a, b) in plane
                        .rows_mut()
                        .flatten()
                        .zip(frame.plane(i).rows().flatten())
                    {
                        let rounded = (u32::from(*b) * scale.1 + scale.0 / 2) / scale.0;
                        *a = u8::try_from(rounded).unwrap_or(u8::MAX);
                    }
                }
            }
        }
        Ok(output.into())
    }

    fn finish(mut self, source: &Source) -> Result<Plan<Container>, ErrorKind> {
        if self.count != self.timeline.pictures.len() {
            return Err(ErrorKind::refused(
                Some(self.track.index),
                Refusal::DamagedVideo,
            ));
        }
        let (_, index) = self.coding.ok_or(ErrorKind::NoFrames)?;
        let mut tracks = vec![self.track.index];
        let mut hidden = self.timeline.hidden(self.track.index).into_iter().collect();
        let output = index.finish(self.companions.as_mut(), &mut tracks, &mut hidden)?;
        let samples = Spool::from_file(
            self.file
                .into_inner()
                .map_err(std::io::IntoInnerError::into_error)?,
        );
        let made = Remuxed {
            output,
            tracks,
            range: self.timeline.range,
            to_end: self.timeline.to_end,
            hidden,
            caveats: self
                .original
                .map(|f| (f.luma_bits, f.chroma_bits))
                .filter(|&bits| bits != (8, 8))
                .map(|bits| crate::Caveat::VideoDepth {
                    track: self.track.index,
                    bits,
                })
                .into_iter()
                .chain(
                    self.assumed_transfer
                        .then_some(crate::Caveat::VideoTransferAssumed {
                            track: self.track.index,
                        }),
                )
                .chain(self.companions.into_iter().flat_map(|a| a.caveats))
                .collect(),
        };
        Plan::prepared(source, made, Prepared::Encoded(samples), self.to)
    }
}
