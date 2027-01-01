//! Direct RTP delivery from a private spool of complete Annex B pictures.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::time::Duration;

use media_h264::Units;
use rtp::{H264, Prepared, Sender};

use super::{Target, Video};
use crate::input::Input;
use crate::origin::{Origin, Spool};
use crate::{Action, Caveat, Error, ErrorKind, Refusal, Selection};

/// A complete, checked H.264 track ready for non-interleaved RTP.
/// Clones share the temporary file. Each send starts at the first picture
/// with its own read cursor and caller-supplied packet state.
#[derive(Clone, Debug)]
#[must_use = "call send_h264 to deliver the prepared stream"]
pub struct AvcStream {
    /// Identity of the source at planning time.
    from: Origin,

    /// Video track in the source.
    track: u32,

    /// Profile, constraints and level shared by the checked SPSs.
    profile: [u8; 3],

    /// Number of access units in decoding order.
    pictures: usize,

    /// Combined size of Annex B pictures, excluding private framing.
    bytes: u64,

    /// Playout duration in 90 kHz ticks.
    duration: u64,

    /// Metadata loss and timeline shift.
    caveats: Vec<Caveat>,

    /// Length, DTS, PTS, duration and Annex B bytes of each picture.
    spool: Spool,
}

impl Selection<'_> {
    /// Prepare a complete MP4 or `QuickTime` `avc1` video track for direct RTP
    /// delivery. Checks every sample and writes the pictures to a temporary
    /// file without encoding. The stream starts with an IDR and repeats
    /// parameter sets in-band before each IDR. See [`AvcStream::send_h264`].
    ///
    /// # Errors
    /// Requires one uncut, progressive track with a single configuration,
    /// continuous timing and exact 90 kHz timestamps. Also fails if reading
    /// or staging a picture fails or the source changes.
    pub fn prepare_h264(&self) -> Result<AvcStream, Error> {
        AvcStream::prepare(self)
            .map_err(|kind| Error::new(Action::Stream, self.source().origin().name(), kind))
    }
}

impl AvcStream {
    fn prepare(selection: &Selection<'_>) -> Result<Self, ErrorKind> {
        let mut video = Video::new(selection, Target::Rtp)?;
        let mut out = BufWriter::new(tempfile::tempfile_in(Spool::folder())?);
        let mut bytes = 0;
        video.visit(|picture, duration| {
            let size = picture.bytes.len() as u64;
            for field in [size, picture.dts, picture.pts, duration] {
                out.write_all(&field.to_be_bytes())?;
            }
            out.write_all(picture.bytes)?;
            bytes += size;
            Ok(())
        })?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        Ok(Self {
            from: video.source.origin().clone(),
            track: video.lane.described.index,
            profile: video.avc.profile,
            pictures: video.lane.available,
            bytes,
            duration: video.times.duration,
            caveats: video.caveats,
            spool: Spool::from_file(file),
        })
    }

    /// The selected video track index in the original source.
    #[must_use]
    pub const fn track(&self) -> u32 {
        self.track
    }

    /// Profile, constraint flags and level, in SDP `profile-level-id` order.
    #[must_use]
    pub const fn profile_level_id(&self) -> [u8; 3] {
        self.profile
    }

    /// Number of complete access units, one marker per access unit.
    #[must_use]
    pub const fn pictures(&self) -> usize {
        self.pictures
    }

    /// Total prepared video bytes including four-byte start codes. RTP
    /// omits those start codes and adds its own packet and fragment headers.
    #[must_use]
    pub const fn annex_b_bytes(&self) -> u64 {
        self.bytes
    }

    /// Presentation duration in 90 kHz ticks, including the final picture.
    #[must_use]
    pub const fn duration_ticks(&self) -> u64 {
        self.duration
    }

    /// What changes when leaving the source container. Includes the
    /// [clock origin](Caveat::TransportStart) before adding the session offset.
    #[must_use]
    pub fn caveats(&self) -> &[Caveat] {
        &self.caveats
    }

    /// Deliver H.264 as single NALs and FU-A in RFC 6184 mode 1. Each
    /// callback receives a deadline relative to the first decode time
    /// and a datagram. Wait and send the entire datagram before returning
    /// success. Choose a random initial timestamp, SSRC and sequence for
    /// a real session. The caller owns the clock, sockets and RTCP.
    ///
    /// The RTP timestamp is the 90 kHz presentation time relative to the
    /// first decode time, added to `initial_timestamp` with wrap. It may go
    /// backwards for B pictures. Deadlines advance in decoding order. Each
    /// picture's packets are spread by Annex B byte position over its
    /// decode interval, capped at 50 ms to bound the delay for low frame rates.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// use media::{Kind, rtp};
    ///
    /// let stream = media::open("talk.mp4")?.only(Kind::Video).prepare_h264()?;
    /// let mut sender = rtp::Sender::new(42, 1234);
    /// let mut markers = 0;
    /// stream.send_h264(&mut sender, 96, 9000, 1200, |_, packet| {
    ///     let data = rtp::Packet::decode(packet.bytes()).unwrap();
    ///     markers += usize::from(data.header.marker);
    ///     Ok(())
    /// })?;
    /// assert_eq!(markers, stream.pictures());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Requires a dynamic payload type (96 to 127) and at least 15 bytes
    /// per datagram including the RTP header. Fails on a source change,
    /// read error, packetization failure or callback error. Only successful
    /// callbacks advance the sequence and sender counts. A new call starts
    /// at the beginning with the supplied session state.
    pub fn send_h264(
        &self,
        sender: &mut Sender,
        payload_type: u8,
        initial_timestamp: u32,
        datagram_bytes: u16,
        send: impl FnMut(Duration, &Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), Error> {
        let failed = |kind| Error::new(Action::Stream, self.from.name(), kind);
        if !(96..=127).contains(&payload_type) {
            return Err(failed(ErrorKind::H264PayloadType(payload_type)));
        }
        if datagram_bytes < H264::MIN_DATAGRAM_BYTES {
            return Err(failed(rtp::Error::H264Budget(datagram_bytes).into()));
        }
        let source = self.from.open().map_err(failed)?;
        self.deliver(
            sender,
            payload_type,
            initial_timestamp,
            datagram_bytes,
            send,
        )
        .map_err(failed)?;
        self.from.check(&source).map_err(failed)
    }

    fn deliver(
        &self,
        sender: &mut Sender,
        payload_type: u8,
        initial_timestamp: u32,
        datagram_bytes: u16,
        mut send: impl FnMut(Duration, &Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), ErrorKind> {
        let mut input = BufReader::new(self.spool.read());
        let mut picture = Vec::new();
        let mut out = Vec::with_capacity(usize::from(datagram_bytes));
        for _ in 0..self.pictures {
            let clock = Clock::read(&mut input, &mut picture)?;
            let timestamp = initial_timestamp.wrapping_add(clock.pts);
            let invalid = |e| ErrorKind::refused(Some(self.track), Refusal::H264(e));
            let mut units = Units::after_start_codes(&picture)
                .map_err(invalid)?
                .peekable();
            let mut offset = 0;
            while let Some(next) = units.next() {
                let nal = next.map_err(invalid)?.bytes;
                let last = units.peek().is_none();
                let mut packets =
                    sender.h264(payload_type, timestamp, nal, last, datagram_bytes)?;
                loop {
                    let position = packets.position();
                    let Some(packet) = packets.prepare(&mut out)? else {
                        break;
                    };

                    // The first datagram covers the start code position.
                    let at = if position == 0 {
                        offset
                    } else {
                        offset + 4 + position
                    };
                    let due = clock.at(at, picture.len()).ok_or_else(|| {
                        ErrorKind::refused(Some(self.track), Refusal::TransportTiming)
                    })?;
                    send(due, &packet)?;
                    packet.sent();
                }
                offset += 4 + nal.len();
            }
        }
        Ok(())
    }
}

/// Decode schedule and sampling instant of one staged picture.
struct Clock {
    /// Elapsed decode time in ticks since the first picture.
    dts: u64,

    /// Low 32 bits of the relative presentation time.
    pts: u32,

    /// Decode duration in ticks.
    duration: u64,
}

impl Clock {
    fn read(input: &mut impl Read, picture: &mut Vec<u8>) -> io::Result<Self> {
        let mut field = || -> io::Result<u64> {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            Ok(u64::from_be_bytes(bytes))
        };
        let size = field()?;
        if size == 0 || size > Input::LARGEST_FRAME {
            return Err(io::Error::other("invalid prepared picture size"));
        }
        let clock = Self {
            dts: field()?,
            pts: u32::try_from(field()? & u64::from(u32::MAX)).map_err(io::Error::other)?,
            duration: field()?,
        };
        let len = usize::try_from(size).map_err(io::Error::other)?;
        picture.clear();
        picture.try_reserve(len).map_err(io::Error::other)?;
        picture.resize(len, 0);
        input.read_exact(picture)?;
        Ok(clock)
    }

    /// Round once to a nanosecond, independently for each packet.
    fn at(&self, offset: usize, size: usize) -> Option<Duration> {
        if offset >= size {
            return None;
        }
        let rate = u64::from(H264::CLOCK_RATE);
        let window = self.duration.min(rate / 20);
        let total = size as u128;
        let phase = u128::from(self.dts % rate) * total + u128::from(window) * offset as u128;

        // Including the fraction of the next second gives less than 1.05 s.
        let nanos = phase * 1_000_000_000 / (total * u128::from(rate));
        Some(Duration::new(self.dts / rate, u32::try_from(nanos).ok()?))
    }
}
