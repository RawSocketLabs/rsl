//! Which picture to make of a source.

use std::mem;
use std::path::Path;
use std::time::Duration;

use media_isobmff::Code;
use media_types::{Packet, Packing};

use super::decoded::Decoded;
use super::reel::{Choice, Reel};
use super::view::{Bounds, View};
use super::{Image, Thumbnail};
use crate::input::Input;
use crate::origin::Origin;
use crate::scan::Scan;
use crate::splice::{FromMatroska, Splice};
use crate::{
    Action, Caveat, Codec, Error, ErrorKind, Kind, Matroska, Mp4, Note, Refusal, Setup, Source,
    Stored,
};

/// Which picture to take of a source, and how large to make it. See [`Source::thumbnail`].
#[derive(Clone, Copy, Debug)]
#[must_use = "it only says what to take"]
pub struct Shot<'a> {
    source: &'a Source,
    track: Option<u32>,
    at: Option<Duration>,
    is_keyframe: bool,
    most: Bounds,
}

/// The frame that was chosen, as the source stores it.
struct Taken {
    choice: Choice,
    packet: Packet,

    /// What the decoder starts with.
    setup: Vec<u8>,

    view: View,

    /// Whether anything that might have been chosen can't be read.
    is_damaged: bool,
}

impl Source {
    /// Makes a picture of one that its video shows. So far the video has to be H.264, and the picture a PNG file.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let cover = folder.path().join("cover.png");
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
        }
    }
}

impl Shot<'_> {
    /// Bytes that a frame may have. The largest of any level of H.264 are far smaller.
    const LARGEST: u64 = 256 << 20;

    /// Takes the picture that is on at this time, from the start of the source as in [`Source::range`]. Where nothing is,
    /// it is the one before that, or else the first. Of times that were cut off after three digits, the picture that was
    /// meant is taken.
    pub const fn at(mut self, time: Duration) -> Self {
        self.at = Some(time);
        self
    }

    /// Takes the last keyframe until that time instead, or the first of all if there is none. That is quicker, as nothing
    /// else has to be decoded, and so far it is all that can be: without this, [`at`](Self::at) has to be the time of a
    /// keyframe.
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

    /// Decodes the picture and works out the new file, without writing anything yet. Its name has to end in `.png`.
    ///
    /// # Errors
    /// If the file is there already, or its name ends in anything else. If the source has no video, several tracks of it of
    /// which none was chosen, or the track that was chosen is none. If the time is after its end, or that of a picture that
    /// is no keyframe, unless [`keyframe`](Self::keyframe) was asked for. If the video is not H.264 or uses something of it
    /// that can't be decoded, or the picture can't be shown in sRGB, as with HDR. If all of it is damaged, or the source was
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
        let track = self.choose_track()?;
        let refused = |reason: Refusal| ErrorKind::no_picture(track, reason);
        let index = track as usize;
        let setups = &self.source.tracks()[index].setups;
        let first = setups.first().ok_or(ErrorKind::NoFrames)?;
        // Before the time is looked for, but only if no frame of it can be decoded.
        if !setups.iter().any(|setup| Self::check(setup).is_ok()) {
            Self::check(first).map_err(refused)?;
        }
        let taken = match self.source.stored() {
            Stored::Mp4(stored) => self.of_mp4(stored, index)?,
            Stored::Matroska(stored) => self.of_matroska(stored, index)?,
            // They have no video that is not refused by now.
            Stored::Flac(_) | Stored::Wav(_) | Stored::Ogg(_) => {
                return Err(ErrorKind::NoTrackOf(Kind::Video));
            }
        };

        let setup = &setups[taken.packet.setup as usize];
        let frame = self.read(track, &taken.packet)?;
        // Only what is packed in some other way was refused.
        let frame = setup.packing.unpack(&frame);
        let frame = frame.ok_or_else(|| refused(Refusal::Packed))?;
        let decoded = Decoded::of_h264(&taken.setup, &frame).map_err(refused)?;

        let format = decoded.picture.format();
        let size = (format.width, format.height);
        let is_uncropped = taken.view.cropped(size).is_none();
        let rendering = taken.view.rendering(size, decoded.pixels, self.most);
        let rendering = rendering.map_err(refused)?;
        let color = taken.view.color();
        let picture = decoded.picture.rendered(color, &rendering);
        let picture = picture.map_err(|error| refused(error.into()))?;
        let bytes = image.encode(&picture).map_err(refused)?;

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
                .then_some(Caveat::DamagedPicture { track }),
            is_uncropped.then_some(Caveat::Uncropped { track }),
            is_assumed.then_some(Caveat::ColorsAssumed {
                track,
                primaries,
                matrix,
            }),
        ];
        Ok(Thumbnail {
            to: image,
            from: self.source.origin().clone(),
            new: Origin::Planned(None),
            image,
            bytes,
            width: rendering.width,
            height: rendering.height,
            track,
            at: choice.at,
            instead_of: choice.instead_of,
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
        match setup.packing {
            Packing::Encrypted => Err(Refusal::Encrypted),
            _ if setup.codec != Codec::H264 => Err(Refusal::Undecoded(setup.coding())),
            Packing::Whole | Packing::Stripped(_) => Ok(()),
            _ => Err(Refusal::Packed),
        }
    }

    /// Chooses among the frames of the track at `index`, and says which it is, and which packet that is. It
    /// is one that can be decoded, as far as its setup says.
    fn choose(
        &self,
        splice: &Splice<'_>,
        index: usize,
        is_damaged: bool,
    ) -> Result<(Choice, Packet), ErrorKind> {
        let lane = splice.lane(index);
        if lane.available == 0 {
            return Err(ErrorKind::NoFrames);
        }
        let start = splice.start.ok_or(ErrorKind::TimeRange)?;
        let reel = Reel::new(&lane, start)?;
        let choice = reel.choose(lane.described.index, self.at, self.is_keyframe);
        let choice = choice.map_err(|kind| match kind {
            ErrorKind::PastEnd { end, .. } => ErrorKind::PastEnd { end, is_damaged },
            other => other,
        })?;
        let packet = lane.packets().nth(choice.place);
        let packet = packet.ok_or(ErrorKind::NoFrames)?;
        let track = &self.source.tracks()[index];
        Self::check(&track.setups[packet.setup as usize])
            .map_err(|reason| ErrorKind::no_picture(track.index, reason))?;
        Ok((choice, packet))
    }

    fn of_mp4(&self, stored: &Mp4, index: usize) -> Result<Taken, ErrorKind> {
        let source = self.source;
        let refused = |reason| ErrorKind::no_picture(source.tracks()[index].index, reason);
        let splice = Splice::of_mp4(stored, source.tracks(), source.size());
        let is_damaged = source.is_damaged();
        let (choice, packet) = self.choose(&splice, index, is_damaged)?;
        let setup = packet.setup as usize;
        let entry = stored.tracks[index].entries.get(setup);
        let bytes = entry.and_then(|entry| entry.get(Code(*b"avcC")));
        Ok(Taken {
            choice,
            packet,
            setup: bytes.ok_or_else(|| refused(Self::no_setup()))?.to_vec(),
            view: View::of_mp4(stored, index, setup).map_err(refused)?,
            is_damaged,
        })
    }

    fn of_matroska(&self, stored: &Matroska, index: usize) -> Result<Taken, ErrorKind> {
        let source = self.source;
        let track = source.tracks()[index].index;
        let refused = |reason| ErrorKind::no_picture(track, reason);
        let view = View::of_matroska(stored, index).map_err(refused)?;
        let setup = stored.tracks[index].setup();
        let setup = setup.ok_or_else(|| refused(Self::no_setup()))?;
        let input = Input::new(source.origin().open()?, source.size(), Scan::CHUNK);
        let laid_out = FromMatroska { source, stored }.lay_out(&[track], input);
        let mut laid_out = laid_out.map_err(|kind| match kind {
            // That is about new files.
            ErrorKind::Refused { reason, .. } => refused(reason),
            other => other,
        })?;
        let notes = mem::take(&mut laid_out.notes).finish();
        let is_damage = |note: &Note| matches!(note, Note::Damaged(_));
        let is_damaged = source.is_damaged() || notes.iter().any(is_damage);
        let (choice, packet) = self.choose(&laid_out.splice(source), index, is_damaged)?;
        Ok(Taken {
            choice,
            packet,
            setup: setup.into_owned(),
            view,
            is_damaged,
        })
    }

    fn no_setup() -> Refusal {
        Refusal::Setup(Codec::H264.to_string())
    }

    /// The bytes of `packet`, which is within the file.
    fn read(&self, track: u32, packet: &Packet) -> Result<Vec<u8>, ErrorKind> {
        let bytes = packet.payload.stored_len();
        if bytes > Self::LARGEST {
            return Err(ErrorKind::no_picture(track, Refusal::LargeFrame { bytes }));
        }
        let origin = self.source.origin();
        let mut input = Input::new(origin.open()?, self.source.size(), 0);
        let frame = input.start_of(&packet.payload, bytes)?;
        origin.check(input.reading())?;
        Ok(frame)
    }
}
