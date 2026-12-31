//! Convert the displayed pictures of a track to H.264 in presentation order.

mod decode;
mod output;
mod timeline;

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use media_h264::{Encoder, Kind as Unit};
use media_isobmff::Code;
use media_matroska::{Block, Id, Shape, Track as MatroskaTrack};
use media_picture::{Edges, Format, Frame, Layout, Picture};
use media_types::{Packing, Payload};

use self::decode::{Decoding, Ready, Shown};
use self::output::Index;
use self::timeline::Timeline;
use crate::input::Input;
use crate::origin::Spool;
use crate::remux::Remuxed;
use crate::scan::Scan;
use crate::splice::lane::Lane;
use crate::splice::{FromMatroska, Splice};
use crate::thumbnail::View;
use crate::{
    Action, Codec, Container, Error, ErrorKind, Kind, Plan, Refusal, Selection, Source, Stored,
    Track,
};

/// Encode one video track into an MP4 or Matroska file without other tracks.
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
pub struct H264<'a> {
    /// Input tracks and optional time range.
    selection: Selection<'a>,

    /// Requested luma quantizer, before adjustment to fit the selected level.
    qp: u8,

    /// Maximum distance between independently decodable pictures.
    interval: u32,
}

/// New samples in presentation order. Only a successful encode reaches the index.
struct Encoded<'a> {
    /// Display order and timing of the selected pictures.
    timeline: Timeline,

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

    /// Sample precision before any reduction to 8 bits.
    depth: Option<(u8, u8)>,

    /// Chosen by the first displayed picture.
    coding: Option<(Encoder, Index)>,

    /// Length-prefixed sample reused by the encoder.
    sample: Vec<u8>,
}

impl<'a> H264<'a> {
    pub(crate) const fn new(selection: Selection<'a>) -> Self {
        Self {
            selection,
            qp: 26,
            interval: 60,
        }
    }

    /// Request a luma quantizer from 0 to 51, by default 26. Smaller
    /// numbers keep more detail. Even zero is lossy. The encoder can
    /// increase this to stay within its declared level.
    pub const fn quantizer(mut self, qp: u8) -> Self {
        self.qp = qp;
        self
    }

    /// At most this many pictures per group, by default 60. Use one to
    /// make every picture independently decodable. See [`Encoder::key_interval`].
    pub const fn key_interval(mut self, pictures: u32) -> Self {
        self.interval = pictures;
        self
    }

    /// Prepare a video-only MP4 or Matroska file. Nothing is written to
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
    /// progressive SDR 4:2:0 with even dimensions and square pixels.
    /// Greater sample depths are rounded to 8 bits and reported in the plan.
    /// Samples outside the selection can still be decoded as references.
    /// If the video starts late, the file waits for its first picture.
    /// Nonzero Matroska video codec delay, negative video timestamps and
    /// gaps between explicitly timed blocks are unsupported.
    ///
    /// # Errors
    ///
    /// If the selection has no video or several video tracks, the
    /// container, timing or format is unsupported, the video is damaged,
    /// or reading, temporary storage or encoding fails.
    pub fn plan_as(&self, to: Container) -> Result<Plan<Container>, Error> {
        let source = self.selection.source();
        self.prepare(source, to)
            .map_err(|kind| Error::new(Action::Convert, source.origin().name(), kind))
    }

    fn prepare(&self, source: &Source, to: Container) -> Result<Plan<Container>, ErrorKind> {
        if !matches!(to, Container::Mp4 { .. } | Container::Matroska) {
            return Err(ErrorKind::VideoContainer);
        }
        let mut videos = self.selection.indices()?;
        videos.retain(|&i| source.tracks()[i as usize].kind == Kind::Video);
        let track = match videos[..] {
            [] => return Err(ErrorKind::NoTrackOf(Kind::Video)),
            [track] => track,
            _ => return Err(ErrorKind::SeveralVideos(videos)),
        };
        let index = track as usize;
        let refused = |reason: Refusal| ErrorKind::refused(Some(track), reason);
        if self.qp > 51 {
            return Err(refused(media_h264::EncodeError::Quantizer.into()));
        }
        if source.is_damaged() {
            return Err(refused(Refusal::DamagedVideo));
        }
        let origin = source.origin();
        let mut input = Input::new(origin.open()?, source.size(), Scan::CHUNK);
        let mut facts = Vec::new();
        let layout;
        let splice = match source.stored() {
            Stored::Mp4(stored) => {
                let mut splice = Splice::of_mp4(stored, source.tracks(), source.size());
                splice.inspect_hevc(stored, &[track], &mut input, &mut facts)?;
                splice
            }
            Stored::Matroska(stored) => {
                let selected = &stored.tracks[index];
                Self::display(selected, &mut input)?;
                let read = Input::new(origin.open()?, source.size(), Scan::CHUNK);
                let mut spans = Vec::new();
                layout = FromMatroska { source, stored }.lay_out_with(&[track], read, |block| {
                    Self::block(selected, block, &mut spans)
                })?;
                Self::durations(spans).map_err(refused)?;
                if layout.notes.first_damage().is_some() {
                    return Err(refused(Refusal::DamagedVideo));
                }
                layout.splice(source)
            }
            _ => return Err(ErrorKind::OtherFormat(source.format())),
        };
        let cut = splice.asked(self.selection.range)?;
        let timeline = Timeline::new(&splice, track, cut, to)?;
        self.encode(source, to, &splice.lane(index), timeline, &mut input)
    }

    fn encode(
        &self,
        source: &Source,
        to: Container,
        lane: &Lane<'_>,
        timeline: Timeline,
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
            track: lane.described,
            to,
            view,
            file: BufWriter::new(tempfile::tempfile_in(Spool::folder())?),
            offset: 0,
            count: 0,
            coding: None,
            depth: None,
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
                encoded.push(shown, self)?;
            }
        }
        decoder.finish(&mut ready).map_err(refused)?;
        for shown in ready.drain() {
            encoded.push(shown, self)?;
        }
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
                let view = View::of_mp4(stored, index, number)?;
                let entry = &stored.tracks[index].entries[number];

                // QuickTime field handling. Only one field per picture
                // is progressive. Never discard ambiguous field declarations.
                let fields = Code(*b"fiel");
                if entry.atoms.iter().filter(|a| a.code == fields).count() > 1
                    || entry
                        .get(fields)
                        .is_some_and(|bytes| !matches!(bytes, [1, _]))
                {
                    return Err(Refusal::VideoDisplay);
                }

                // Spherical Video V2. A monoscopic st3d is the only
                // layout that needs no projection or stereo signalling.
                let stereo = Code(*b"st3d");
                if entry.atoms.iter().any(|a| a.code == Code(*b"sv3d"))
                    || entry.atoms.iter().filter(|a| a.code == stereo).count() > 1
                    || entry.get(stereo).is_some_and(|bytes| bytes != [0; 5])
                {
                    return Err(Refusal::VideoDisplay);
                }
                let setup = match description.codec {
                    Codec::H264 => entry.get(Code::AVCC),
                    Codec::H265 => entry.get(Code::HVCC),
                    Codec::Av1 => entry.get(Code(*b"av1C")),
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
    fn push(&mut self, shown: Shown, options: &H264<'_>) -> Result<(), ErrorKind> {
        let refused = |r: Refusal| ErrorKind::refused(Some(self.track.index), r);
        let Some(slot) = self
            .timeline
            .released(shown.packet, self.count)
            .map_err(refused)?
        else {
            return Ok(());
        };
        let format = self
            .view
            .for_encoding(shown.picture.format(), shown.pixels)
            .map_err(refused)?;
        if matches!(format.color.transfer, 16 | 18) {
            return Err(refused(Refusal::VideoHdr));
        }
        let bits = (format.luma_bits, format.chroma_bits);
        if self.depth.get_or_insert(bits) != &bits {
            return Err(refused(media_h264::EncodeError::Changed.into()));
        }
        let input = Self::samples(shown.picture, format).map_err(refused)?;
        let format = *input.format();
        if self.coding.is_none() {
            let encoder = self
                .timeline
                .encoder(format, options.qp)
                .map_err(refused)?
                .key_interval(options.interval);
            let index = Index::new(
                self.to,
                self.track,
                self.timeline.clock,
                self.timeline.delay,
                format,
                encoder.setup(),
            )?;
            self.coding = Some((encoder, index));
        }
        let (encoder, index) = self.coding.as_mut().ok_or(ErrorKind::NoFrames)?;
        let size = loop {
            let kind = encoder
                .encode(&input, &mut self.sample)
                .map_err(|e| refused(e.into()))?;
            let size = self.sample.len() as u64;
            let payload = Payload::contiguous(self.offset, size).ok_or(ErrorKind::TimeRange)?;
            if index.add(slot, kind == Unit::IdrSlice, payload)? {
                break size;
            }

            // The tentative P picture has not left this buffer. A fresh
            // IDR depends on none of its reconstructed samples.
            encoder.request_keyframe();
        };
        self.file.write_all(&self.sample)?;
        self.offset += size;
        self.count += 1;
        Ok(())
    }

    /// Only a change of precision or an explicit container override needs a copy.
    fn samples(picture: Picture, mut format: Format) -> Result<Picture, Refusal> {
        if format.layout != Layout::Yuv420
            || !(8..=16).contains(&format.luma_bits)
            || !(8..=16).contains(&format.chroma_bits)
        {
            return Err(media_h264::EncodeError::Format.into());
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
                    let scale = if format.color.range == media_picture::Range::Full {
                        ((1_u32 << bits) - 1, 255)
                    } else {
                        (1_u32 << (bits - 8), 1)
                    };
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

    fn finish(self, source: &Source) -> Result<Plan<Container>, ErrorKind> {
        if self.count != self.timeline.pictures.len() {
            return Err(ErrorKind::refused(
                Some(self.track.index),
                Refusal::DamagedVideo,
            ));
        }
        let (_, index) = self.coding.ok_or(ErrorKind::NoFrames)?;
        let samples = Spool::from_file(
            self.file
                .into_inner()
                .map_err(std::io::IntoInnerError::into_error)?,
        );
        let made = Remuxed {
            output: index.finish()?,
            tracks: vec![self.track.index],
            range: self.timeline.range,
            to_end: self.timeline.to_end,
            hidden: Vec::new(),
            caveats: self
                .depth
                .filter(|&bits| bits != (8, 8))
                .map(|bits| crate::Caveat::VideoDepth {
                    track: self.track.index,
                    bits,
                })
                .into_iter()
                .collect(),
        };
        Plan::encoded(source, made, samples, self.to)
    }
}
