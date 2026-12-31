//! Which picture to make of a source.

use std::borrow::Cow;
use std::mem;
use std::path::Path;
use std::time::Duration;

use media_isobmff::Code;
use media_picture::{Color, Picture, Rendering};
use media_types::{Packet, Packing};

use super::alpha::{Alpha, is_transparent};
use super::decoded::{Decoded, Decoding};
use super::reel::{Choice, Reel};
use super::view::{Bounds, View};
use super::{Image, Shown, Thumbnail};
use crate::exact::Exact;
use crate::hevc::Headers;
use crate::input::Input;
use crate::origin::Origin;
use crate::scan::Scan;
use crate::splice::lane::Lane;
use crate::splice::{FromMatroska, Splice};
use crate::{
    Action, Caveat, Codec, Error, ErrorKind, Kind, Matroska, Mp4, Note, Refusal, Setup, Source,
    Stored,
};

/// Which picture to take of a source, and how large to make it. See [`Source::thumbnail`].
#[derive(Clone, Copy, Debug)]
#[must_use = "it only says what to take"]
pub struct Shot<'a> {
    pub(super) source: &'a Source,
    pub(super) track: Option<u32>,
    pub(super) at: Option<Duration>,
    pub(super) is_keyframe: bool,
    pub(super) most: Bounds,
    quality: Option<u8>,
}

/// A decoded picture, and what to make of it.
pub(super) struct Ready {
    pub(super) picture: Picture,

    /// How opaque each of its pixels is, if a mask is present.
    pub(super) alpha: Option<Picture>,

    /// What the source says of the colors besides the picture itself.
    pub(super) color: Color,

    pub(super) rendering: Rendering,
    pub(super) shown: Shown,
    pub(super) caveats: Vec<Caveat>,
}

/// The frame that was chosen.
struct Taken {
    choice: Choice,
    decoded: Decoded,
    alpha: Option<Picture>,
    view: View,

    /// Whether anything that might have been chosen can't be read.
    is_damaged: bool,
}

/// Where a frame is, and all that it takes to decode it.
struct Place<'a> {
    lane: &'a Lane<'a>,

    /// The index of its track.
    track: u32,

    /// The wanted packet, and which of the track it is.
    packet: Packet,
    number: usize,

    /// The size that the container says its picture has.
    size: (u32, u32),

    /// What the decoder starts with for each [setup](Packet::setup) of the track, if it is there.
    setups: &'a [Option<Cow<'a, [u8]>>],

    /// Packet numbers that may carry earlier HEVC parameter set replacements.
    sets_at: &'a [usize],

    /// All that was noted about the source.
    notes: &'a [Note],
}

impl Source {
    /// Makes a picture of AV1, H.264, H.265, VP9 or Motion JPEG video, or a smaller copy of a JPEG or PNG image.
    /// The new picture is a PNG or JPEG file.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let cover = folder.path().join("cover.jpg");
    /// use std::time::Duration;
    ///
    /// let talk = media::open("talk.mp4")?;
    /// let shot = talk.thumbnail().at(Duration::from_secs(1)).keyframe().width(100);
    /// let thumbnail = shot.plan(&cover)?;
    /// println!("{thumbnail}");
    /// thumbnail.run()?;
    /// # assert_eq!((thumbnail.width(), thumbnail.height()), (100, 56));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Without [`at`](Shot::at) it is the last keyframe within the first tenth of the video, as many start with something
    /// black. The picture is turned as it is to be shown and cropped to what is, in the colors of sRGB with 8 bits. Its
    /// pixels are square. If they are not in the source it gets smaller in one direction, and it is never made larger. It
    /// is of full size unless [`width`](Shot::width) or [`height`](Shot::height) say less.
    ///
    /// For H.265 the packet is selected by presentation time even when later pictures
    /// had to be decoded first. Seeking restores in-band parameter sets from the
    /// active sample description. The display window and pixel shape from the stream
    /// apply where the container gives no crop or pixel shape of its own.
    ///
    /// For a VP9 packet with several spatial layers the thumbnail uses the last picture shown
    /// in that packet. Hidden frames can supply references for later pictures.
    /// For VP9 in `WebM` or Matroska, a second VP9 stream in the block additions
    /// can supply transparency. PNG keeps it and JPEG puts [white](Caveat::OnWhite) behind it.
    ///
    /// Of an image there is nothing to choose but the size. It is turned the way that the camera noted, and nothing else
    /// that is noted in the file gets into the new one, such as the place where it was taken. Where it is transparent, a PNG
    /// file is, too. A JPEG file can't be, so there is [white](Caveat::OnWhite) behind it.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let photo = folder.path().join("photo.png");
    /// # media::open("talk.mp4")?.thumbnail().plan(&photo)?.run()?;
    /// # let small = folder.path().join("small.jpg");
    /// let photo = media::open(&photo)?;
    /// photo.thumbnail().width(100).plan(&small)?.run()?;
    /// # assert_eq!(media::open(&small)?.images()[0].width, 100);
    /// # Ok(())
    /// # }
    /// ```
    pub const fn thumbnail(&self) -> Shot<'_> {
        Shot {
            source: self,
            track: None,
            at: None,
            is_keyframe: false,
            most: Bounds {
                width: None,
                height: None,
            },
            quality: None,
        }
    }
}

impl Shot<'_> {
    /// Takes the picture that is on at this time, from the start of the source as in [`Source::range`]. Where nothing is,
    /// it is the one before that, or else the first. Of times that were cut off after three digits, the picture that was
    /// meant is taken.
    ///
    /// Most pictures can only be decoded after others, though not those of Motion JPEG. So everything from the last
    /// keyframe on is decoded that others may depend on. In a video with few keyframes that takes a while: see
    /// [`keyframe`](Self::keyframe).
    pub const fn at(mut self, time: Duration) -> Self {
        self.at = Some(time);
        self
    }

    /// Takes the last keyframe until that time instead, or the first of all if there is none. That is quicker, as nothing
    /// else has to be decoded.
    pub const fn keyframe(mut self) -> Self {
        self.is_keyframe = true;
        self
    }

    /// Takes a picture of the video track with this [index](crate::Track::index). That has to be said if there are several.
    pub const fn track(mut self, index: u32) -> Self {
        self.track = Some(index);
        self
    }

    /// Makes the picture at most this many pixels wide, and as high as fits that. At least it is one.
    pub fn width(mut self, most: u32) -> Self {
        self.most.width = Some(most.max(1));
        self
    }

    /// Makes the picture at most this many pixels high. With [`width`](Self::width) it fits into both.
    pub fn height(mut self, most: u32) -> Self {
        self.most.height = Some(most.max(1));
        self
    }

    /// How close a JPEG file comes to the picture, from 1 to 100. Without this it is 90, where few people see a
    /// difference. 75 is good enough for small ones, and the file is clearly smaller. Any other
    /// number is an error when the new file is planned, and so is any at all for a PNG file.
    pub const fn quality(mut self, quality: u8) -> Self {
        self.quality = Some(quality);
        self
    }

    /// Decodes the picture and works out the new file, without writing anything yet. Its name has to end in `.png`,
    /// `.jpg` or `.jpeg`.
    ///
    /// # Errors
    /// If the file is there already, or its name ends in anything else. If the source has neither video nor an image, several
    /// tracks of video of which none was chosen, or the track that was chosen is none. If a time, keyframe or track was
    /// asked for and it is an image. If the time is after its end, or a
    /// [`keyframe`](Self::keyframe) was asked for and it shows none. If the video or image uses something that can't be
    /// decoded, or the picture can't be shown in sRGB, as with HDR. If there is no such
    /// [`quality`](Self::quality), or any was asked for and it is to be a PNG file. If all of it is damaged, or the source was
    /// changed since it was opened.
    pub fn plan(&self, to: impl AsRef<Path>) -> Result<Thumbnail, Error> {
        let to = to.as_ref();
        let image = Image::of_new(to)?;
        self.plan_as(image)?.named(to)
    }

    /// The same given what the new file is to be instead of its name. [`Thumbnail::named`] then says where to put it, or
    /// [`Thumbnail::write`] writes it to anything.
    ///
    /// # Errors
    /// As for [`plan`](Self::plan), except for what is about the name.
    pub fn plan_as(&self, image: Image) -> Result<Thumbnail<Image>, Error> {
        let origin = self.source.origin();
        let thumbnail = self.take(image);
        // If the source was changed meanwhile, that explains whatever went wrong.
        let thumbnail = origin.open().and(thumbnail);
        thumbnail.map_err(|kind| Error::new(Action::Picture, origin.name(), kind))
    }

    fn take(&self, image: Image) -> Result<Thumbnail<Image>, ErrorKind> {
        let encoder = image.encoder(self.quality)?;
        let mut ready = match self.source.images() {
            [first, ..] => self.of_image(first)?,
            [] => self.of_video()?,
        };
        ready.alpha = ready
            .alpha
            .filter(|mask| is_transparent(mask, ready.rendering.hidden));
        let shown = ready.shown;
        let refused = |reason: Refusal| ErrorKind::no_picture(shown.track(), reason);
        let bytes = encoder.encode(&ready).map_err(refused)?;
        if ready.alpha.is_some() && image == Image::Jpeg {
            ready.caveats.push(Caveat::OnWhite);
        }
        Ok(Thumbnail {
            to: image,
            from: self.source.origin().clone(),
            new: Origin::Planned(None),
            image,
            bytes,
            width: ready.rendering.width,
            height: ready.rendering.height,
            shown,
            is_keyframe: self.is_keyframe,
            caveats: ready.caveats,
        })
    }

    /// Decodes the picture of the video that was asked for.
    fn of_video(&self) -> Result<Ready, ErrorKind> {
        let track = self.choose_track()?;
        let refused = |reason: Refusal| ErrorKind::no_picture(track, reason);
        let index = track as usize;
        let setups = &self.source.tracks()[index].setups;
        let first = setups.first().ok_or(ErrorKind::NoFrames)?;
        // Before the time is looked for, but only if no frame of it can be decoded.
        if !setups.iter().any(|setup| Self::check(setup).is_ok()) {
            Self::check(first).map_err(refused)?;
        }
        let mut taken = match self.source.stored() {
            Stored::Mp4(stored) => self.of_mp4(stored, index)?,
            Stored::Matroska(stored) => self.of_matroska(stored, index)?,
            // They have no video that is not refused by now.
            Stored::Flac(_)
            | Stored::Wav(_)
            | Stored::Ogg(_)
            | Stored::Jpeg(_)
            | Stored::Png(_) => return Err(ErrorKind::NoTrackOf(Kind::Video)),
        };
        let decoded = taken.decoded;

        let format = decoded.picture.format();
        let size = (format.width, format.height);
        taken.view.default_window(size, decoded.display);
        let is_uncropped = taken.view.cropped(size).is_none();
        let rendering = taken.view.rendering(format, decoded.pixels, self.most);
        let rendering = rendering.map_err(refused)?;
        let color = taken.view.color();

        let stated = color.or(format.color);
        let used = stated.completed(format);
        let is_colored = format.layout.planes() > 1;
        let assumed = |stated: u8, used: u8| (is_colored && stated != used).then_some(used);
        let primaries = assumed(stated.primaries, used.primaries);
        let matrix = assumed(stated.matrix, used.matrix);
        // For high definition and wide colors, the rest follows from what is said of them.
        let is_clear = used.matrix == 9 || (stated.matrix == 1 && used.primaries == 1);
        let is_assumed = !is_clear && (primaries.is_some() || matrix.is_some());
        let choice = taken.choice;
        let caveats = [
            taken.is_damaged.then_some(Caveat::Damaged),
            choice
                .is_missing
                .then_some(Caveat::MissingPicture { track }),
            decoded
                .is_damaged
                .then_some(Caveat::DamagedPicture { track: Some(track) }),
            is_uncropped.then_some(Caveat::Uncropped { track }),
            is_assumed.then_some(Caveat::ColorsAssumed {
                track,
                primaries,
                matrix,
            }),
        ];
        Ok(Ready {
            picture: decoded.picture,
            alpha: taken.alpha,
            color,
            rendering,
            shown: Shown::Video {
                track,
                at: choice.at,
                instead_of: choice.instead_of,
            },
            caveats: caveats.into_iter().flatten().collect(),
        })
    }

    /// The only video track, or the one that was asked for.
    fn choose_track(&self) -> Result<u32, ErrorKind> {
        let tracks = self.source.tracks();
        if let Some(index) = self.track {
            let track = tracks.get(index as usize);
            let kind = track.ok_or(ErrorKind::NoTrack(index))?.kind;
            return if kind == Kind::Video {
                Ok(index)
            } else {
                Err(ErrorKind::no_picture(index, Refusal::NoPictures))
            };
        }
        let videos = tracks.iter().filter(|track| track.kind == Kind::Video);
        let videos: Vec<_> = videos.map(|track| track.index).collect();
        match videos[..] {
            [] => Err(ErrorKind::NoTrackOf(Kind::Video)),
            [index] => Ok(index),
            _ => Err(ErrorKind::SeveralVideos(videos)),
        }
    }

    /// Whether frames with this setup can be read and decoded.
    fn check(setup: &Setup) -> Result<(), Refusal> {
        if setup.external {
            return Err(Refusal::External);
        }
        if setup.packing == Packing::Encrypted {
            return Err(Refusal::Encrypted);
        }
        let _ = Decoding::constructor(setup)?;
        match setup.packing {
            Packing::Whole | Packing::Stripped(_) => Ok(()),
            _ => Err(Refusal::Packed),
        }
    }

    /// Chooses among the frames of the track at `index`, and says which it is.
    fn choose(
        &self,
        lane: &Lane<'_>,
        start: Option<Exact>,
        is_damaged: bool,
        suppressed: &[usize],
    ) -> Result<(Choice, Packet), ErrorKind> {
        if lane.available == 0 {
            return Err(ErrorKind::NoFrames);
        }
        let reel = Reel::new(lane, start.ok_or(ErrorKind::TimeRange)?, suppressed)?;
        let choice = reel.choose(lane.described.index, self.at, self.is_keyframe);
        let choice = choice.map_err(|kind| match kind {
            ErrorKind::PastEnd { end, .. } => ErrorKind::PastEnd { end, is_damaged },
            other => other,
        })?;
        let packet = lane.packets().nth(choice.place);
        Ok((choice, packet.ok_or(ErrorKind::NoFrames)?))
    }

    /// A reset can discard an entire pending group. Reselect the last
    /// earlier picture on the edit timeline, within the same configuration.
    /// Limit retries to the capacity of a single HEVC picture buffer.
    fn decode(
        &self,
        mut wanted: Place<'_>,
        mut choice: Choice,
        start: Option<Exact>,
        damaged: bool,
        mut suppressed: Vec<usize>,
    ) -> Result<(Choice, Decoded), ErrorKind> {
        let empty = || ErrorKind::no_picture(wanted.track, Refusal::EmptyFrame);
        for _ in 0..=16 {
            if let Some(decoded) = self.try_picture(&wanted)? {
                return Ok((choice, decoded));
            }
            let at = suppressed.partition_point(|&place| place < wanted.number);
            suppressed.insert(at, wanted.number);
            let (previous, packet) = self.choose(wanted.lane, start, damaged, &suppressed)?;
            // An edit can clip both the discarded picture and its
            // predecessor to the same presentation time.
            let earlier = previous.at < choice.at
                || (previous.at == choice.at
                    && matches!((packet.pts, wanted.packet.pts), (Some(before), Some(now)) if before < now));
            if !earlier || packet.setup != wanted.packet.setup {
                return Err(empty());
            }
            choice = previous;
            wanted.number = previous.place;
            wanted.packet = packet;
        }
        Err(empty())
    }

    /// Decode through the wanted packet. Only a picture that was
    /// explicitly discarded after decoding permits a new selection.
    fn try_picture(&self, wanted: &Place<'_>) -> Result<Option<Decoded>, ErrorKind> {
        let refused = |reason: Refusal| ErrorKind::no_picture(wanted.track, reason);
        let origin = self.source.origin();
        let mut input = Input::new(origin.open()?, self.source.size(), 0);
        let described = &self.source.tracks()[wanted.track as usize].setups;
        let described = &described[wanted.packet.setup as usize];
        let start = Decoding::constructor(described).map_err(refused)?;
        let mut decoding = start();

        let earliest = wanted.earliest(&self.source.tracks()[wanted.track as usize].setups);
        let mut first = if decoding.has_dependents() {
            wanted.first().max(earliest)
        } else {
            wanted.number
        };
        if first > earliest {
            let packet = wanted.lane.packets().nth(first);
            let packet = packet.ok_or(ErrorKind::NoFrames)?;
            match self.prepare(wanted, &packet, &mut input, &mut decoding) {
                Ok(frame) if !decoding.is_dependent(&frame, first == wanted.number) => {}
                Ok(_) => first = earliest,

                // An unreadable setup may precede a restart that was not marked in the container.
                Err(ErrorKind::NoPicture { .. })
                    if decoding.can_restart() && first < wanted.number =>
                {
                    first = earliest;
                }
                Err(error) => return Err(error),
            }
            decoding = start();
        }

        if first > earliest && !wanted.sets_at.is_empty() {
            self.replay(wanted, earliest..first, &mut input, &mut decoding)?;
        }

        let mut from = None;
        let mut failure = None;
        let mut packets = wanted.lane.packets().enumerate().skip(first);
        while let Some((number, packet)) = packets.next() {
            let frame = match self.prepare(wanted, &packet, &mut input, &mut decoding) {
                Ok(frame) => frame,
                Err(error @ ErrorKind::NoPicture { .. })
                    if number < wanted.number && decoding.can_restart() =>
                {
                    failure.get_or_insert(error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let at = Place::offset(&packet);

            // A false sync flag can take us farther back than necessary. A later independent
            // sequence supersedes both a decoding failure and any earlier hole in the file.
            if decoding.restart(&frame, number == wanted.number) {
                failure = None;
                from = Some(at);
            }
            let from = *from.get_or_insert(at);
            if number < wanted.number {
                if failure.is_none()
                    && let Err(reason) = decoding.pass(&frame)
                {
                    if !decoding.can_restart() {
                        return Err(refused(reason));
                    }
                    failure = Some(refused(reason));
                }
                continue;
            }
            if let Some(error) = failure {
                return Err(error);
            }
            if decoding.waiting(&frame, true).map_err(refused)? {
                let following = packets.map(|(_, packet)| packet);
                if !self.wait_for_output(wanted, &mut input, &mut decoding, following)? {
                    origin.check(input.reading())?;
                    return Ok(None);
                }
            }
            origin.check(input.reading())?;
            let mut decoded = decoding.finish(&frame, wanted.size).map_err(refused)?;
            // The decoder can't always tell: the numbers of pictures start over after 16 of them, or a few more.
            decoded.is_damaged |= Note::any_loss_between(wanted.notes, from.min(at), from.max(at));
            return Ok(Some(decoded));
        }
        Err(ErrorKind::NoFrames)
    }

    /// Restore changed HEVC parameter sets before a sync sample without
    /// decoding the intervening pictures.
    fn replay(
        &self,
        wanted: &Place<'_>,
        range: std::ops::Range<usize>,
        input: &mut Input<'_>,
        decoding: &mut Decoding,
    ) -> Result<(), ErrorKind> {
        let mut packets = wanted.lane.packets();
        let mut next = 0;
        for &n in wanted.sets_at {
            if n >= range.end {
                break;
            }
            if n >= range.start {
                let packet = packets.nth(n - next).ok_or(ErrorKind::NoFrames)?;
                next = n + 1;
                let frame = self.prepare(wanted, &packet, input, decoding)?;
                if let Decoding::H265(decoder) = decoding {
                    decoder
                        .remember(&frame)
                        .map_err(|why| ErrorKind::no_picture(wanted.track, why))?;
                }
            }
        }
        Ok(())
    }

    /// Continue within the same sample description while the selected
    /// picture is queued. Bound both empty packets and large access units.
    fn wait_for_output(
        &self,
        wanted: &Place<'_>,
        input: &mut Input<'_>,
        decoding: &mut Decoding,
        packets: impl Iterator<Item = Packet>,
    ) -> Result<bool, ErrorKind> {
        let refused = |reason| ErrorKind::no_picture(wanted.track, reason);
        let mut left = Input::LARGEST_FRAME;
        for (number, packet) in packets.enumerate() {
            if packet.setup != wanted.packet.setup {
                break;
            }
            let length = packet.payload.stored_len();
            if number >= 64 || length > left {
                return Err(refused(Refusal::H265(media_h265::Error::Limit(
                    "thumbnail lookahead",
                ))));
            }
            let frame = self.prepare(wanted, &packet, input, decoding)?;
            let bytes = u64::try_from(frame.len()).expect("a packet fits");
            left = left
                .checked_sub(bytes)
                .ok_or_else(|| refused(Refusal::LargeFrame { bytes }))?;
            match decoding.waiting(&frame, false) {
                Ok(true) => {}
                Ok(false) => break,
                Err(Refusal::EmptyFrame) => return Ok(false),
                Err(error) => return Err(refused(error)),
            }
        }
        Ok(true)
    }

    /// Reads `packet`, and prepares for decoding it.
    fn prepare(
        &self,
        wanted: &Place<'_>,
        packet: &Packet,
        input: &mut Input<'_>,
        decoding: &mut Decoding,
    ) -> Result<Vec<u8>, ErrorKind> {
        let refused = |reason: Refusal| ErrorKind::no_picture(wanted.track, reason);
        let number = packet.setup as usize;
        let described = &self.source.tracks()[wanted.track as usize].setups[number];
        Self::check(described).map_err(refused)?;
        let setup = wanted.setups.get(number).and_then(Option::as_deref);
        decoding.set_up(packet.setup, setup).map_err(refused)?;
        let frame = Self::read(input, wanted.track, packet)?;
        // Only what is packed in some other way was refused.
        let frame = described.packing.unpack(&frame).map(Cow::into_owned);
        frame.ok_or_else(|| refused(Refusal::Packed))
    }

    /// Inspect MP4 samples up to the proposed picture, after Reel's size
    /// check. Only a suppressed selection requires searching beyond it,
    /// since the nearest visible picture could be later in decoding order.
    fn headers(
        &self,
        lane: &Lane<'_>,
        setups: &[Option<Cow<'_, [u8]>>],
        wanted: usize,
    ) -> Result<(Vec<usize>, Vec<usize>), ErrorKind> {
        let origin = self.source.origin();
        let mut input = Input::new(origin.open()?, self.source.size(), Scan::CHUNK);
        let mut sets_at = Vec::new();
        let mut suppressed = Vec::new();
        let mut current = None;
        let mut headers = None;
        for (place, packet) in lane.packets().enumerate() {
            let i = packet.setup as usize;
            let entry = &lane.described.setups[i];
            if current != Some(i) {
                current = Some(i);
                headers = if entry.codec == Codec::H265 && !entry.external {
                    setups
                        .get(i)
                        .and_then(Option::as_deref)
                        .and_then(Headers::new)
                } else {
                    None
                };
            }
            if let Some(headers) = &mut headers {
                let range = packet.payload.ranges().next().unwrap_or_default();
                let facts = headers.inspect(&mut input, range, &entry.packing)?;
                if facts.sets {
                    sets_at.push(place);
                }
                if facts.suppressed {
                    suppressed.push(place);
                }
            }
            if place == wanted && suppressed.last() != Some(&place) {
                break;
            }
        }
        origin.check(input.reading())?;
        Ok((sets_at, suppressed))
    }

    fn of_mp4(&self, stored: &Mp4, index: usize) -> Result<Taken, ErrorKind> {
        let source = self.source;
        let track = source.tracks()[index].index;
        let refused = |reason| ErrorKind::no_picture(track, reason);
        let splice = Splice::of_mp4(stored, source.tracks(), source.size());
        let is_damaged = source.is_damaged();
        let lane = splice.lane(index);
        let mut selected = self.choose(&lane, splice.start, is_damaged, &[])?;
        let entries = stored.tracks[index].entries.iter();
        let setups = entries.map(|entry| {
            let name = match Codec::of_entry(entry) {
                Codec::Av1 => Code(*b"av1C"),
                Codec::H264 => Code::AVCC,
                Codec::H265 => Code::HVCC,
                _ => return None,
            };
            entry.get(name).map(Cow::Borrowed)
        });
        let setups: Vec<_> = setups.collect();
        let mut sets_at = Vec::new();
        let mut suppressed = Vec::new();
        if lane.described.setups[selected.1.setup as usize].codec == Codec::H265 {
            // An earlier keyframe may already be the picture on screen
            // if the nominal exact-time candidate is hidden.
            let through = if selected.0.instead_of.is_some() {
                usize::MAX
            } else {
                selected.0.place
            };
            (sets_at, suppressed) = self.headers(&lane, &setups, through)?;
            if !suppressed.is_empty() {
                selected = self.choose(&lane, splice.start, is_damaged, &suppressed)?;
            }
        }
        let (choice, packet) = selected;
        let view = View::of_mp4(stored, index, packet.setup as usize).map_err(refused)?;
        let (choice, decoded) = self.decode(
            Place {
                lane: &lane,
                track,
                packet,
                number: choice.place,
                size: view.stored(),
                setups: &setups,
                sets_at: &sets_at,
                notes: source.notes(),
            },
            choice,
            splice.start,
            is_damaged,
            suppressed,
        )?;
        Ok(Taken {
            choice,
            decoded,
            alpha: None,
            view,
            is_damaged,
        })
    }

    fn of_matroska(&self, stored: &Matroska, index: usize) -> Result<Taken, ErrorKind> {
        let source = self.source;
        let track = source.tracks()[index].index;
        let refused = |reason| ErrorKind::no_picture(track, reason);
        let stored_track = &stored.tracks[index];
        let setup = stored_track.setup();
        let view = View::of_matroska(stored, index, setup.as_deref()).map_err(refused)?;
        if setup.is_none()
            && stored_track.private.is_some()
            && matches!(
                stored_track.codec.as_str(),
                "V_AV1" | "V_VP9" | "V_MPEGH/ISO/HEVC"
            )
        {
            return Err(refused(Refusal::Packed));
        }
        let input = Input::new(source.origin().open()?, source.size(), Scan::CHUNK);
        let mut alpha = Alpha::new(stored_track).map_err(refused)?;
        let laid_out =
            FromMatroska { source, stored }.lay_out_with(&[track], input, |block| alpha.see(block));
        let mut laid_out = laid_out.map_err(|kind| match kind {
            // That is about new files.
            ErrorKind::Refused { reason, .. } => refused(reason),
            other => other,
        })?;

        let notes = mem::take(&mut laid_out.notes).finish();
        let is_damage = |note: &Note| matches!(note, Note::Damaged(_));
        let is_damaged = source.is_damaged() || notes.iter().any(is_damage);
        let splice = laid_out.splice(source);
        let lane = splice.lane(index);
        let (choice, packet) = self.choose(&lane, splice.start, is_damaged, &[])?;
        let (choice, mut decoded) = self.decode(
            Place {
                lane: &lane,
                track,
                packet,
                number: choice.place,
                size: view.stored(),
                setups: &[setup],
                sets_at: laid_out.sets_at(index),
                notes: &notes,
            },
            choice,
            splice.start,
            is_damaged,
            Vec::new(),
        )?;
        let alpha = alpha.decode(source, choice.place, &notes, &mut decoded)?;
        Ok(Taken {
            choice,
            decoded,
            alpha,
            view,
            is_damaged,
        })
    }

    /// The bytes of `packet`, which is within the file.
    fn read(input: &mut Input<'_>, track: u32, packet: &Packet) -> Result<Vec<u8>, ErrorKind> {
        let bytes = packet.payload.stored_len();
        if bytes > Input::LARGEST_FRAME {
            return Err(ErrorKind::no_picture(track, Refusal::LargeFrame { bytes }));
        }
        Ok(input.start_of(&packet.payload, bytes)?)
    }
}

impl Place<'_> {
    /// Which packet of the track to start with. If there is no keyframe before the wanted one, it is the first, and the
    /// decoder says what is missing.
    fn first(&self) -> usize {
        if self.packet.key {
            return self.number;
        }
        let first = self.packet.pts.and_then(|pts| self.lane.decode_from(pts));
        first.map_or(0, |(first, _)| first.min(self.number))
    }

    /// Dependencies stop at a change of codec. HEVC also starts fresh
    /// when the active sample description changes.
    fn earliest(&self, setups: &[Setup]) -> usize {
        let codec = &setups[self.packet.setup as usize].codec;
        let before = self.lane.packets().take(self.number).enumerate();
        let others = before.filter(|(_, packet)| {
            if *codec == Codec::H265 {
                packet.setup != self.packet.setup
            } else {
                &setups[packet.setup as usize].codec != codec
            }
        });
        others.last().map_or(0, |(number, _)| number + 1)
    }

    /// Where `packet` starts in the file.
    fn offset(packet: &Packet) -> u64 {
        packet
            .payload
            .ranges()
            .next()
            .map_or(0, |range| range.start)
    }
}
