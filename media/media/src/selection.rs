//! What of a file is to go into another one.

use std::ops::{Bound, RangeBounds};
use std::path::Path;
use std::time::Duration;

use crate::{Container, Conversion, Error, ErrorKind, Kind, Plan, Source, Track};

/// Part of a [`Source`]: some of its tracks, for some of its time.
///
/// Each call narrows it down further, in any order. Nothing is checked until [`plan`](Self::plan) or
/// [`convert`](Self::convert).
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it is planned or converted"]
pub struct Selection<'a> {
    source: &'a Source,

    /// What tracks have to be to be kept.
    tracks: Vec<Wanted>,

    /// When it starts and ends. `None` is for all of the file, from before it starts to play.
    pub(crate) range: Option<(Duration, Option<Duration>)>,
}

/// Which tracks to keep.
#[derive(Clone, Debug)]
enum Wanted {
    Indices(Vec<u32>),
    Kind(Kind),
}

impl Wanted {
    fn has(&self, track: &Track) -> bool {
        match self {
            Self::Indices(indices) => indices.contains(&track.index),
            Self::Kind(kind) => *kind == track.kind,
        }
    }
}

impl Source {
    /// Takes only what plays in this time. Zero is where the file starts to play, as for
    /// [`length`](Self::length). `..=` means the same as `..`, because a time has no width.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let clip = folder.path().join("clip.mp4");
    /// use std::time::Duration;
    ///
    /// let talk = media::open("talk.mp4")?;
    /// let plan = talk
    ///     .range(Duration::from_millis(700)..Duration::from_millis(1700))
    ///     .plan(&clip)?;
    /// println!("{plan}");
    /// plan.run()?;
    /// # assert_eq!(media::open(&clip)?.tracks().len(), 2);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The first picture is the one that is on screen at the start. Frames are copied and not coded anew,
    /// so everything from the keyframe before it has to be in the file too. Players are told not to show
    /// that, but it is there for anyone who looks: see [`Hidden`](crate::Hidden). A picture that is already on
    /// when the range starts is stored as starting there, because many players get it wrong if a cut goes
    /// through one. Uncompressed sound is cut to the sample.
    ///
    /// The start and the end are moved to the nearest tick of the clock of the first video track, or of the
    /// first track if there is no video. If a picture starts from half a millisecond before to a millisecond
    /// after, it is taken to be the one that was meant, because times are often written with three digits.
    /// All other tracks are cut at that same time, to the nearest tick of their own clocks.
    ///
    /// What the source is makes no difference to that, only what the new file is. A Matroska or `WebM` file
    /// can't say that pictures are not to be shown. An MP4 file with fragments can, but browsers then throw them
    /// away, and what depends on them with it. So a new one of either kind starts with the keyframe before the
    /// range, unless one starts there or is still on, and sound and text start then as well. For transparent VP9
    /// in Matroska or `WebM`, both the color and opacity streams must start with a keyframe. It ends later if
    /// pictures in the range depend on later ones. [`Caveat::Wider`](crate::Caveat::Wider) says by how much.
    /// Another video track may start later than the first, within the range. Then it starts with the keyframe
    /// before that: see [`Caveat::StartsEarly`](crate::Caveat::StartsEarly). Pictures that are stored after that
    /// keyframe and shown before it are left out, because they may need earlier ones.
    ///
    /// Sound in a Matroska or `WebM` file is taken in whole blocks: all that start in the range. A decoder may need
    /// a little of the sound before that, so the first may be off, for up to 80 milliseconds of Opus. An MP4 file
    /// has that little before, and says that it is not to be heard, with fragments or without.
    pub fn range(&self, range: impl RangeBounds<Duration>) -> Selection<'_> {
        self.all().range(range)
    }

    /// Takes only the tracks with these [indices](Track::index), in the order of the file.
    ///
    /// Unless that is certain to be all of them, a new Matroska file does not go by the `SegmentUUID` and
    /// `SegmentFilename` of its source. Others may name it by these to play some track along with it.
    pub fn keep(&self, tracks: impl IntoIterator<Item = u32>) -> Selection<'_> {
        self.all().keep(tracks)
    }

    /// Takes only tracks of this kind.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let sound = folder.path().join("talk.m4a");
    /// media::open("talk.mp4")?
    ///     .only(media::Kind::Audio)
    ///     .plan(&sound)?
    ///     .run()?;
    /// # assert_eq!(media::open(&sound)?.tracks().len(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn only(&self, kind: Kind) -> Selection<'_> {
        self.all().only(kind)
    }

    /// Plans a copy of the whole file. MP4 starts with its index and has no fragments unless
    /// requested with [`plan_as`](Self::plan_as). For a transport stream select one complete
    /// H.264 video track. See [`Container::MpegTs`] for timing and temporary space requirements.
    ///
    /// The new file is of the kind that its name says. What an MP4 file holds can go into a Matroska file, and
    /// into a `WebM` file if browsers can play it from there. What either of those holds can go into an MP4 file.
    /// Frames are copied as they are, and what can't be carried over is among the [caveats](Plan::caveats).
    ///
    /// Matroska mostly counts in milliseconds, so times are rounded on the way there. On the way back they become
    /// exact again: those of sound follow from how many samples each frame has, and those of pictures from the
    /// frame rate, if the file has an even one.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let new = folder.path().join("talk.mkv");
    /// let plan = media::open("talk.mp4")?.plan(&new)?;
    /// for caveat in plan.caveats() {
    ///     println!("{caveat:?}");
    /// }
    /// plan.run()?;
    /// # assert_eq!(media::open(&new)?.format(), media::Format::Matroska);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Of a Matroska or `WebM` file this goes through all blocks, but not the frames in them, or only their first
    /// few bytes if the new file is MP4. If it is not, it does so twice for a range of time.
    ///
    /// # Errors
    /// As for [`Selection::plan`].
    pub fn plan(&self, to: impl AsRef<Path>) -> Result<Plan, Error> {
        self.all().plan(to)
    }

    /// The same given what the new file is to be instead of its name. [`Plan::named`] then says where to put it.
    ///
    /// This is how to have fragments, with which a file can be played piece by piece in a browser:
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let new = folder.path().join("live.mp4");
    /// use std::time::Duration;
    ///
    /// use media::Container;
    ///
    /// let fragments = Some(Duration::from_secs(2));
    /// let plan = media::open("talk.mp4")?.plan_as(Container::Mp4 { fragments })?;
    /// println!("{plan}");
    /// plan.named(&new)?.run()?;
    /// # assert_eq!(media::open(&new)?.format(), media::Format::Mp4 { fragmented: true });
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Only what plays is taken then, while a plain copy also has what its source hides.
    ///
    /// # Errors
    /// As for [`Selection::plan_as`].
    pub fn plan_as(&self, container: Container) -> Result<Plan<Container>, Error> {
        self.all().plan_as(container)
    }

    /// Plans a WAV (`.wav`), FLAC (`.flac`) or Ogg Opus (`.opus`, `.ogg`) file from FLAC,
    /// Opus or integer PCM. If several tracks have sound, [`keep`](Self::keep) chooses one.
    ///
    /// WAV and FLAC preserve integer input samples. Opus input is decoded and rounded to
    /// 16 bits at 48 kHz. Opus output is lossy and accepts mono or left/right stereo at
    /// 8,000 through 384,000 Hz. A selection is cut on the source clock and resampled to
    /// 48 kHz if needed. Its length is rounded once to the nearest output sample, with
    /// a minimum of one. [`Caveat::Resampled`](crate::Caveat::Resampled) reports the rate
    /// change. Filter peaks beyond full scale are limited before encoding.
    ///
    /// Use [`convert_as`](Self::convert_as) with [`Container::OggOpus`] to choose
    /// its bitrate. Each plan chooses a stream serial once, so repeated writes of the
    /// same plan have identical bytes.
    ///
    /// Except for WAV, the source is decoded once to find its length and any damage, then
    /// again when writing. Only the size of a new FLAC file depends on the encoded sound.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("../codecs/flac/tests/clips")?;
    /// # let folder = tempfile::tempdir()?;
    /// # let new = folder.path().join("talk.wav");
    /// let conversion = media::open("stereo24.flac")?.convert(&new)?;
    /// for caveat in conversion.caveats() {
    ///     println!("{caveat}");
    /// }
    /// conversion.run()?;
    /// # assert_eq!(std::fs::metadata(&new)?.len(), 68 + 1920 * 6);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Where frames are damaged or missing there is silence, so that everything after it stays where it was: see
    /// [`Caveat::Silence`](crate::Caveat::Silence). There is silence too where the source plays nothing, as before
    /// sound that starts later than the pictures: see [`Caveat::Pause`](crate::Caveat::Pause). What an edit list hides
    /// or repeats is hidden or repeated in the new file. If the source has a checksum of its sound and all of it is
    /// asked for, that is checked too: see [`Caveat::OtherSound`](crate::Caveat::OtherSound).
    ///
    /// The sound of an Opus frame depends on those before it. So for a range, decoding starts a second before that. The
    /// samples can still differ in the last few bits from those of the whole file, and by more in rare cases, such as
    /// steady tones that were encoded as speech.
    ///
    /// # Errors
    /// As for [`Selection::convert`].
    pub fn convert(&self, to: impl AsRef<Path>) -> Result<Conversion, Error> {
        self.all().convert(to)
    }

    /// The same given what the new file is to be instead of its name. [`Conversion::named`] then says where to put
    /// it, or [`Conversion::write`] writes it to anything.
    ///
    /// # Errors
    /// As for [`Selection::convert`], except for what is about the name.
    pub fn convert_as(&self, container: Container) -> Result<Conversion<Container>, Error> {
        self.all().convert_as(container)
    }

    /// Package a complete AVC video, AAC-LC audio or both as DASH segments.
    /// See [`Dash`](crate::Dash) for an example.
    pub fn dash(&self) -> crate::Dash<'_> {
        self.all().dash()
    }

    /// Package the tracks as on-demand HLS without re-encoding.
    /// See [`Hls`](crate::Hls) for an example.
    pub fn hls(&self) -> crate::Hls<'_> {
        self.all().hls()
    }

    /// Encode one video track as AV1. Add [sound](crate::Av1::copy_audio) for MP4 output.
    pub fn av1(&self) -> crate::Av1<'_> {
        self.all().av1()
    }

    /// Encode one video track as H.264. Add [sound](crate::H264::copy_audio) for MP4 output.
    /// Use [`Self::keep`] to choose among several video tracks.
    pub fn h264(&self) -> crate::H264<'_> {
        self.all().h264()
    }

    const fn all(&self) -> Selection<'_> {
        Selection {
            source: self,
            tracks: Vec::new(),
            range: None,
        }
    }
}

impl<'a> Selection<'a> {
    /// The same as [`Source::range`]. Of two ranges, what is in both is taken. Both count from the start
    /// of the file.
    pub fn range(mut self, range: impl RangeBounds<Duration>) -> Self {
        let bound = |bound: Bound<&Duration>| match bound {
            Bound::Included(&time) | Bound::Excluded(&time) => Some(time),
            Bound::Unbounded => None,
        };
        let (from, to) = (bound(range.start_bound()), bound(range.end_bound()));
        if from.is_some() || to.is_some() {
            let (old_from, old_to) = self.range.unwrap_or_default();
            let to = to.into_iter().chain(old_to).min();
            self.range = Some((from.unwrap_or_default().max(old_from), to));
        }
        self
    }

    /// The same as [`Source::keep`], of the tracks that are still selected.
    pub fn keep(mut self, tracks: impl IntoIterator<Item = u32>) -> Self {
        let indices = tracks.into_iter().collect();
        self.tracks.push(Wanted::Indices(indices));
        self
    }

    /// The same as [`Source::only`], of the tracks that are still selected.
    pub fn only(mut self, kind: Kind) -> Self {
        self.tracks.push(Wanted::Kind(kind));
        self
    }

    /// Works out the new file without creating the destination. [`Container::MpegTs`]
    /// prepares a temporary copy. The file name has to fit what is in it.
    ///
    /// # Errors
    /// If the file is there already, there is nothing to put in it, or it can't be stated what is to be in
    /// it. Or if the source was changed since it was opened. Or if the new file can't be of the kind that its
    /// name says: MP4, Matroska and `WebM` files can become one another, but a Matroska file can't become a `WebM`
    /// one. A `QuickTime` file can become Matroska. A single AVC track from MP4 or `QuickTime`
    /// can become MPEG-TS.
    pub fn plan(&self, to: impl AsRef<Path>) -> Result<Plan, Error> {
        Plan::at(self, to.as_ref())
    }

    /// The same as [`Source::plan_as`], of what is selected.
    ///
    /// # Errors
    /// As for [`plan`](Self::plan), except for what is about the name.
    pub fn plan_as(&self, container: Container) -> Result<Plan<Container>, Error> {
        Plan::new(self, container)
    }

    /// The same as [`Source::convert`], of what is selected. A range starts and ends at the nearest sample. If
    /// there are pictures it is moved to where they change, as [`Source::range`] says, whether they are selected or
    /// not. So the sound of a range fits an MP4 cut of the same range.
    ///
    /// # Errors
    /// If the file is there already or its name has no supported audio extension. If no sound is selected or several
    /// tracks of it, or it is not FLAC, Opus or PCM with whole numbers. If nothing plays in that time, or it does so
    /// slower or faster than it is stored. If too much of the source is damaged, or it was changed since it was opened.
    /// If the sample rate, the sample size or the channels change within the range, as those of such a file can't. If a
    /// FLAC file is to have more than 8 channels, 2^20 samples a second or more, or 2^36 samples or more.
    /// For Ogg Opus, if the channel layout, rate or bitrate is unsupported or a stream serial cannot be chosen.
    pub fn convert(&self, to: impl AsRef<Path>) -> Result<Conversion, Error> {
        Conversion::at(self, to.as_ref())
    }

    /// The same as [`Source::convert_as`], of what is selected.
    ///
    /// # Errors
    /// As for [`convert`](Self::convert), except for what is about the name.
    pub fn convert_as(&self, container: Container) -> Result<Conversion<Container>, Error> {
        Conversion::new(self, container)
    }

    /// Package the selected audio and video as a static DASH presentation.
    pub fn dash(&self) -> crate::Dash<'a> {
        crate::Dash::new(self.clone())
    }

    /// Package the selected tracks and time range as on-demand HLS.
    pub fn hls(&self) -> crate::Hls<'a> {
        crate::Hls::new(self.clone())
    }

    /// Encode the selected video as AV1. Use [`copy_audio`](crate::Av1::copy_audio) to keep the selected audio.
    pub fn av1(&self) -> crate::Av1<'a> {
        crate::Av1::new(self.clone())
    }

    /// Encode the selected video as H.264. Use [`copy_audio`](crate::H264::copy_audio) to keep the selected audio.
    pub fn h264(&self) -> crate::H264<'a> {
        crate::H264::new(self.clone())
    }

    pub(crate) const fn source(&self) -> &'a Source {
        self.source
    }

    /// The indices of the tracks to keep, at least one.
    pub(crate) fn indices(&self) -> Result<Vec<u32>, ErrorKind> {
        let tracks = self.source.tracks();
        for wanted in &self.tracks {
            match wanted {
                Wanted::Indices(indices) => {
                    let known = |index: &&u32| tracks.iter().any(|track| track.index == **index);
                    if let Some(&index) = indices.iter().find(|index| !known(index)) {
                        return Err(ErrorKind::NoTrack(index));
                    }
                }
                Wanted::Kind(kind) => {
                    if !tracks.iter().any(|track| track.kind == *kind) {
                        return Err(ErrorKind::NoTrackOf(*kind));
                    }
                }
            }
        }
        let kept = tracks
            .iter()
            .filter(|track| self.tracks.iter().all(|wanted| wanted.has(track)));
        let kept: Vec<_> = kept.map(|track| track.index).collect();
        if kept.is_empty() {
            return Err(ErrorKind::NothingSelected);
        }
        Ok(kept)
    }
}
