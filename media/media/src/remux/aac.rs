//! Stage raw AAC access units without applying container edits to their bytes.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::time::Duration;

use media_isobmff::{Code, Entry};
use media_types::{Discard, Edit, Packing, Span};
use rtp::{AacHbr, Prepared, Sender};

use crate::coding::Aac;
use crate::exact::Exact;
use crate::input::Input;
use crate::origin::{Origin, Reading, Spool};
use crate::splice::Splice;
use crate::splice::lane::Lane;
use crate::survey::MOST;
use crate::{Action, Error, ErrorKind, Mp4, Plan, Refusal, Selection, Stored};

/// A complete MP4 AAC-LC track for single-frame AAC-hbr RTP.
/// The private spool holds the original access units in decoding order.
/// Each send starts at the beginning with caller-supplied session state.
#[derive(Clone, Debug)]
#[must_use = "call send_aac to deliver the prepared stream"]
pub struct AacStream {
    /// Original identity to check at delivery.
    from: Origin,

    /// Selected source track.
    track: u32,

    /// Validated configuration for out-of-band signaling.
    setup: Setup,

    /// Number of access units in the spool.
    packets: u64,

    /// Samples omitted before the file starts playing.
    before: u64,

    /// Samples omitted after the file stops playing.
    after: u64,

    /// Permission to deliver samples outside the file's playback interval.
    include_trimmed: bool,

    /// Datagram bytes needed for the largest frame, including both headers.
    minimum: u16,

    /// Big-endian 16-bit lengths followed by raw sample bytes.
    spool: Spool,
}

/// The signaled AAC-LC subset with one sample-rate tick per audio sample.
#[derive(Clone, Debug)]
struct Setup {
    /// Original bytes, including an explicit indication of absent SBR when present.
    config: Vec<u8>,

    /// RTP and sample clock frequency in Hz.
    rate: u32,

    /// Channel count from the codec, as the sample entry can say two for mono.
    channels: u8,
}

impl Setup {
    fn read(entry: &Entry, track: u32) -> Result<Self, ErrorKind> {
        let refused = |why| ErrorKind::refused(Some(track), why);
        match entry.packing {
            Packing::Whole => {}
            Packing::Encrypted => return Err(refused(Refusal::Encrypted)),
            _ => return Err(refused(Refusal::Packed)),
        }
        if entry.codec != Code(*b"mp4a") || entry.object_type() != Some(0x40) {
            return Err(ErrorKind::AacRtpInput);
        }
        let config = entry
            .audio_specific_config()
            .ok_or(ErrorKind::AacRtpConfig)?;
        let audio = entry.audio.ok_or(ErrorKind::AacRtpConfig)?;
        let setup = Self::lc(config).ok_or(ErrorKind::AacRtpConfig)?;

        // Both supported integer frequencies are exact in the MP4 field.
        if audio.rate.to_bits() != f64::from(setup.rate).to_bits() {
            return Err(ErrorKind::AacRtpConfig);
        }
        Ok(setup)
    }

    fn lc(config: &[u8]) -> Option<Self> {
        // Object type 2, indexed frequency, channelConfiguration 1 or 2,
        // and the three GASpecificConfig flags clear. Allow only the known
        // sync extension that explicitly signals sbrPresentFlag = 0.
        let [first, second, tail @ ..] = config else {
            return None;
        };
        if first >> 3 != 2
            || !matches!(second & 0x7f, 8 | 16)
            || !matches!(tail, [] | [0x56, 0xe5, 0])
        {
            return None;
        }
        let aac = Aac::read(config, 0)?;
        let rate = aac.rate?;
        if !matches!(rate, 44_100 | 48_000) || aac.output.is_some() || aac.frame != Some(1024) {
            return None;
        }
        Some(Self {
            config: config.to_vec(),
            rate,
            channels: u8::try_from(aac.channels).ok()?,
        })
    }
}

impl Selection<'_> {
    /// Stage all access units of one clear MP4 or MOV AAC-LC track for RTP.
    /// Check [`AacStream::start_trim`] and [`AacStream::end_trim`] before sending.
    /// Checks signaling, packet boundaries and timing without decoding audio.
    ///
    /// # Errors
    /// Requires one complete track with mono or stereo AAC-LC at 44.1 or 48 kHz,
    /// 1024 samples per frame and no gaps or configuration changes. Accepts a
    /// shorter last sample duration and one normal-speed playback interval.
    /// A nonzero first timestamp requires an edit that locates the audio.
    /// Refuses sample encryption signals and unhandled auxiliary data.
    /// Refuses disabled tracks, conflicting media durations, `iTunSMPB` in
    /// the movie (even unrelated metadata), separate metadata outside it,
    /// samples outside media data or more than 65,536 nonempty top-level
    /// media data boxes. The total payload must fit the media data in the file.
    /// Fails if staging a frame fails or the source changes.
    pub fn prepare_aac(&self) -> Result<AacStream, Error> {
        AacStream::prepare(self)
            .map_err(|kind| Error::new(Action::Stream, self.source().origin().name(), kind))
    }
}

/// The original packets and the single audible interval proved by the
/// MP4. Both delivery paths use the same checks before writing anything.
pub(crate) struct AacTrack<'a> {
    /// Original packet ranges and track clock.
    pub(crate) lane: Lane<'a>,

    /// The only setup used by these samples.
    setup: Setup,

    /// Full coded frame count including encoder delay.
    packets: u64,

    /// Decoded samples that precede playback.
    pub(crate) before: u64,

    /// Decoded samples after the last audible one.
    after: u64,
}

impl<'a> AacTrack<'a> {
    /// Check the sample tables before reading the movie metadata.
    fn check(selection: &Selection<'a>, stored: &'a Mp4, track: u32) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let index = track as usize;
        let audio = &stored.tracks[index];
        if selection.range.is_some() || audio.handler != Code::SOUN {
            return Err(ErrorKind::AacRtpInput);
        }
        if !audio.enabled {
            return Err(ErrorKind::AacDisabled(track));
        }
        if audio.entries.iter().any(|entry| entry.external) {
            return Err(ErrorKind::refused(Some(track), Refusal::External));
        }
        let packets = stored.clear_sample_count(track)?;
        if packets > MOST as u64 {
            return Err(ErrorKind::refused(Some(track), Refusal::TooManyFrames));
        }
        let lane = Splice::of_mp4(stored, source.tracks(), source.size()).lane(index);
        if source.is_damaged() || packets != lane.available as u64 {
            return Err(ErrorKind::AacRtpTiming);
        }
        let first = lane.packets().next().ok_or(ErrorKind::AacRtpTiming)?;
        let entry = audio
            .entries
            .get(first.setup as usize)
            .ok_or(ErrorKind::AacRtpConfig)?;
        let setup = Setup::read(entry, track)?;
        if lane.clock().ticks_per_second() != setup.rate {
            return Err(ErrorKind::AacRtpTiming);
        }
        let (before, after) = Self::timing(stored, &lane, first.setup, audio.duration)?;
        let audible = packets * u64::from(AacStream::FRAME_SAMPLES) - before - after;
        Self::presentation(stored, audio.presentation_duration, audible, setup.rate)?;
        if stored.other_metadata {
            return Err(ErrorKind::AacGapless);
        }
        Ok(Self {
            lane,
            setup,
            packets,
            before,
            after,
        })
    }

    fn open(selection: &Selection<'a>) -> Result<(Self, Reading), ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (Stored::Mp4(stored), &[track]) = (source.stored(), indices.as_slice()) else {
            return Err(ErrorKind::AacRtpInput);
        };
        let checked = Self::check(selection, stored, track)?;
        let (file, moov) = Plan::moov(source, stored)?;

        // A player may apply gapless metadata even without an edit list.
        // Never infer permission to send those samples from the sample table.
        if moov.windows(8).any(|w| w.eq_ignore_ascii_case(b"iTunSMPB")) {
            return Err(ErrorKind::AacGapless);
        }
        Ok((checked, file))
    }

    /// DASH puts the priming in the first segment and can only shorten
    /// the last frame. It has no RTP datagram limit or staging file.
    pub(crate) fn for_dash(selection: &Selection<'a>) -> Result<Self, ErrorKind> {
        let (checked, file) = Self::open(selection).map_err(|error| match error {
            ErrorKind::AacRtpInput => ErrorKind::DashInput,
            other => other,
        })?;
        selection.source().origin().check(&file)?;
        let frame = u64::from(AacStream::FRAME_SAMPLES);
        if checked.before > frame || checked.after >= frame {
            return Err(ErrorKind::DashAudio);
        }
        let Stored::Mp4(movie) = selection.source().stored() else {
            return Err(ErrorKind::DashInput);
        };
        let index = checked.lane.described.index as usize;
        if movie.tracks[index].entries.len() != 1 {
            return Err(ErrorKind::AacRtpConfig);
        }
        Ok(checked)
    }

    pub(crate) const fn channels(&self) -> u8 {
        self.setup.channels
    }

    pub(crate) fn audible(&self) -> Span {
        let ticks = self.packets * u64::from(AacStream::FRAME_SAMPLES) - self.before - self.after;
        Span::new(ticks, self.lane.clock())
    }

    /// Movie and track headers can independently limit playback. A longer
    /// interval also indicates missing samples unless another track can
    /// account for it. Permit rounding up to the next movie tick.
    fn presentation(
        stored: &Mp4,
        track: Option<u64>,
        audible: u64,
        rate: u32,
    ) -> Result<(), ErrorKind> {
        let movie = &stored.movie;
        let only = stored.tracks.len() == 1;
        let span = u128::from(audible) * u128::from(movie.clock.ticks_per_second());
        let rate = u128::from(rate);
        for (duration, exact) in [
            (movie.duration, only),
            (movie.fragment_duration, only),
            (track, true),
        ] {
            if let Some(ticks @ 1..) = duration {
                let end = u128::from(ticks) * rate;
                if end < span || (exact && end - span >= rate) {
                    return Err(ErrorKind::AacPresentation);
                }
            }
        }
        Ok(())
    }

    /// Keep decoding and playback extents separate. A short last sample
    /// duration and a finite edit may describe the same trailing padding.
    fn timing(
        stored: &Mp4,
        lane: &Lane<'_>,
        setup: u32,
        declared: Option<u64>,
    ) -> Result<(u64, u64), ErrorKind> {
        let invalid = || ErrorKind::AacRtpTiming;
        let begin = lane
            .packets()
            .next()
            .and_then(|p| p.dts)
            .ok_or_else(invalid)?;
        let mut end = begin;
        let mut remaining = stored.media_bytes().ok_or(ErrorKind::AacMediaData)?;
        for (i, packet) in lane.packets().enumerate() {
            if packet.setup != setup {
                return Err(ErrorKind::AacRtpConfig);
            }
            let duration = packet.duration.ok_or_else(invalid)?;
            if packet.pts != Some(end)
                || packet.dts != Some(end)
                || packet.discard != Discard::default()
                || !(1..=u64::from(AacStream::FRAME_SAMPLES)).contains(&duration)
                || (i + 1 != lane.available && duration != u64::from(AacStream::FRAME_SAMPLES))
            {
                return Err(invalid());
            }
            end = end.checked_add_unsigned(duration).ok_or_else(invalid)?;

            // Count the full copy before creating a spool. Repeated chunk
            // offsets can otherwise multiply a small file many times.
            let mut ranges = packet.payload.ranges();
            let range = ranges
                .next()
                .filter(|_| ranges.len() == 0)
                .ok_or_else(invalid)?;
            if !stored.contains_media(&range) {
                return Err(ErrorKind::AacMediaData);
            }
            remaining = remaining
                .checked_sub(range.end - range.start)
                .ok_or(ErrorKind::AacPayloadSize)?;
        }

        // A zero mdhd duration can mean the track was not complete when
        // the header was written. A shorter positive one can hide samples.
        if declared.is_some_and(|ticks| ticks != 0 && ticks != end.abs_diff(begin)) {
            return Err(invalid());
        }
        let (start, stop) = match lane.timing.edits.as_slice() {
            // Without an edit, a nonzero first decode time would move
            // both the audible interval and its end relative to the movie.
            [] if begin == 0 => (begin, end),
            [Edit::Play { start, length }] => {
                let stop = if let Some(length) = *length {
                    let exact = Exact::of_span(length).ok_or_else(invalid)?;
                    let ticks = exact.whole_ticks_of(lane.clock()).ok_or_else(invalid)?;
                    if Exact::new(ticks, lane.clock()) != Some(exact) {
                        return Err(invalid());
                    }
                    start.checked_add(ticks).ok_or_else(invalid)?
                } else {
                    end
                };
                (*start, stop)
            }
            _ => return Err(invalid()),
        };
        if start < begin || start >= stop || stop > end {
            return Err(invalid());
        }
        let encoded = lane.available as u64 * u64::from(AacStream::FRAME_SAMPLES);
        Ok((start.abs_diff(begin), encoded - stop.abs_diff(begin)))
    }
}

impl AacStream {
    /// Samples per channel in one encoded access unit.
    pub const FRAME_SAMPLES: u32 = 1024;

    fn prepare(selection: &Selection<'_>) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let from = source.origin();
        let (
            AacTrack {
                lane,
                setup,
                packets,
                before,
                after,
            },
            file,
        ) = AacTrack::open(selection)?;
        let track = lane.described.index;
        let mut input = Input::new(file, source.size(), 1 << 18);
        let staged = Self::stage(&lane, &mut input);
        from.check(input.reading())?;
        let (spool, minimum) = staged?;
        Ok(Self {
            from: from.clone(),
            track,
            setup,
            packets,
            before,
            after,
            include_trimmed: false,
            minimum,
            spool,
        })
    }

    fn stage(lane: &Lane<'_>, input: &mut Input<'_>) -> Result<(Spool, u16), ErrorKind> {
        let mut out = BufWriter::new(tempfile::tempfile_in(Spool::folder())?);
        let mut minimum = 0;
        for packet in lane.packets() {
            let mut ranges = packet.payload.ranges();
            let Some(range) = ranges.next().filter(|_| ranges.len() == 0) else {
                return Err(ErrorKind::AacRtpTiming);
            };
            let size =
                usize::try_from(range.end - range.start).map_err(|_| ErrorKind::AacRtpTiming)?;
            let datagram = AacHbr::datagram_len(size)?;
            minimum = minimum.max(u16::try_from(datagram).map_err(|_| ErrorKind::AacRtpTiming)?);
            let length = u16::try_from(size).map_err(|_| ErrorKind::AacRtpTiming)?;
            out.write_all(&length.to_be_bytes())?;
            out.write_all(input.get(range)?)?;
        }
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        Ok((Spool::from_file(file), minimum))
    }

    /// Selected track in the original file.
    #[must_use]
    pub const fn track(&self) -> u32 {
        self.track
    }

    /// Original `AudioSpecificConfig` for the session's hexadecimal `config` field.
    #[must_use]
    pub fn audio_specific_config(&self) -> &[u8] {
        &self.setup.config
    }

    /// Samples per second, also the RTP clock rate.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.setup.rate
    }

    /// Channels signaled in the codec configuration.
    #[must_use]
    pub const fn channels(&self) -> u8 {
        self.setup.channels
    }

    /// Number of complete access units, one per datagram.
    #[must_use]
    pub const fn packets(&self) -> u64 {
        self.packets
    }

    /// Samples per channel including those excluded by the container.
    #[must_use]
    pub const fn encoded_samples(&self) -> u64 {
        self.packets * Self::FRAME_SAMPLES as u64
    }

    /// Encoded samples per channel before the first one played.
    #[must_use]
    pub const fn start_trim(&self) -> u64 {
        self.before
    }

    /// Encoded samples per channel after the last one played.
    #[must_use]
    pub const fn end_trim(&self) -> u64 {
        self.after
    }

    /// Permit delivery of all encoded samples, including audio that MP4
    /// edits or the final packet duration exclude from playback.
    pub const fn include_trimmed(mut self) -> Self {
        self.include_trimmed = true;
        self
    }

    /// Bytes needed for the largest raw frame, AU headers and RTP header.
    #[must_use]
    pub const fn minimum_datagram_bytes(&self) -> u16 {
        self.minimum
    }

    /// Deliver one complete, marked AAC-hbr packet per access unit. The
    /// timestamp and deadline use the encoded sample clock starting at the
    /// first frame. Wait until the relative deadline and send the entire
    /// datagram before returning success. The caller provides the session's
    /// random identifiers, transport, clock and RTCP.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// use media::{Kind, rtp};
    ///
    /// let audio = media::open("talk.mp4")?.only(Kind::Audio).prepare_aac()?;
    /// assert_eq!((audio.start_trim(), audio.end_trim()), (1024, 256));
    /// let mut sender = rtp::Sender::new(42, 1234);
    /// audio.include_trimmed().send_aac(&mut sender, 97, 500, 1200, |_, packet| {
    ///     let data = rtp::Packet::decode(packet.bytes()).unwrap();
    ///     assert!(rtp::AacHbr::read_single(&data, 97).is_ok());
    ///     Ok(())
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Requires a dynamic payload type (96 to 127), room for every packet
    /// and [`Self::include_trimmed`] for nonzero trim. Fails if the source
    /// changes or a read, packetization or send fails. Only successful
    /// callbacks advance the sender. A new call restarts from the first frame.
    //~ models rfc3640#3.3.6
    pub fn send_aac(
        &self,
        sender: &mut Sender,
        payload_type: u8,
        initial_timestamp: u32,
        datagram_bytes: u16,
        send: impl FnMut(Duration, &Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), Error> {
        let failed = |kind| Error::new(Action::Stream, self.from.name(), kind);
        if !(96..=127).contains(&payload_type) {
            return Err(failed(ErrorKind::AacPayloadType(payload_type)));
        }
        if datagram_bytes < self.minimum {
            return Err(failed(ErrorKind::AacBudget {
                needed: self.minimum,
                available: datagram_bytes,
            }));
        }
        if !self.include_trimmed && (self.before != 0 || self.after != 0) {
            return Err(failed(ErrorKind::AacTrimmed {
                before: self.before,
                after: self.after,
            }));
        }
        let source = self.from.open().map_err(failed)?;
        self.deliver(sender, payload_type, initial_timestamp, send)
            .map_err(failed)?;
        self.from.check(&source).map_err(failed)
    }

    fn deliver(
        &self,
        sender: &mut Sender,
        payload_type: u8,
        mut timestamp: u32,
        mut send: impl FnMut(Duration, &Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), ErrorKind> {
        let mut input = BufReader::new(self.spool.read());
        let mut frame = vec![0; usize::from(self.minimum)];
        let mut out = Vec::with_capacity(frame.len());
        let rate = u64::from(self.sample_rate());
        for index in 0..self.packets {
            let mut length = [0; 2];
            input.read_exact(&mut length)?;
            let size = usize::from(u16::from_be_bytes(length));
            let bytes = frame.get_mut(..size).ok_or(ErrorKind::AacRtpTiming)?;
            input.read_exact(bytes)?;

            // Round only once per absolute position, including at 44.1 kHz.
            let samples = index * u64::from(Self::FRAME_SAMPLES);
            let due = Duration::from_secs(samples / rate)
                + Duration::from_nanos((samples % rate) * 1_000_000_000 / rate);
            let packet = AacHbr::new(timestamp, bytes)?.prepare(
                sender,
                payload_type,
                self.minimum,
                &mut out,
            )?;
            send(due, &packet)?;
            packet.sent();
            timestamp = timestamp.wrapping_add(Self::FRAME_SAMPLES);
        }
        Ok(())
    }
}
