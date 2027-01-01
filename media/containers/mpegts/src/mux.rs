//! Variable-rate single-program output. One AVC access unit is one PES.
//! The next PCR brackets the previous picture's delivery even at low frame rates.

mod wire;

use core::fmt;

use crate::{Packet, PesHeader};

/// One coded H.264 picture, in decode order. Both timestamps use the same
/// unwrapped 90 kHz clock. Only the bytes on the wire wrap after 33 bits.
///
/// Supply a complete Annex B access unit beginning with a four-byte start
/// code and an access unit delimiter. From each random access point onward,
/// provide every SPS and PPS before it is needed, even if it was sent earlier.
/// The muxer checks only the delimiter. AVC 24-hour pictures, which cannot
/// have explicit timestamps, are unsupported.
///
/// The program map supplies no timing values. Include VUI timing in the
/// stream if successive non-still pictures in presentation order are over
/// 700 ms apart, or if HRD parameters set `low_delay_hrd_flag` to 1.
/// The [DTS limit](AvcMuxer::MAX_INTERVAL) applies independently.
//~ models itu-t-h222-0#2.7.4
//~ models itu-t-h222-0#2.14.1
#[derive(Clone, Copy, Debug)]
pub struct AvcAccessUnit<'a> {
    /// Elementary bytes, including the delimiter.
    pub bytes: &'a [u8],

    /// Presentation timestamp. Pictures may be reordered.
    pub pts: u64,

    /// Decode timestamp. The first must allow for [clock lead](AvcMuxer::LEAD).
    pub dts: u64,

    /// A decoder can start here without any prior pictures or configuration.
    pub random_access: bool,
}

/// A variable-rate MPEG-TS file containing one H.264 stream in program 1.
///
/// Call [`Self::packets`] in decode order, draining each iterator. Append
/// [`Self::finish`] to bracket the last payload with a second clock reading.
/// A failed validation leaves the previous completed picture in effect.
///
/// The muxer schedules program clock references and writes packet bytes.
/// It does not pace a network sender or check a decoder's buffer model.
/// No frames or output packets are allocated internally.
///
/// ```no_run
/// # use media_mpegts::{AvcAccessUnit, AvcMuxer};
/// # fn copy(pictures: impl Iterator<Item = AvcAccessUnit<'static>>, mut out: impl std::io::Write) -> Result<(), Box<dyn std::error::Error>> {
/// // Constrained Baseline, level 3.0. Use the values for your own stream.
/// let mut mux = AvcMuxer::new([66, 0xc0, 30]);
/// for picture in pictures {
///     for packet in mux.packets(picture)? {
///         out.write_all(&packet)?;
///     }
/// }
/// out.write_all(&mux.finish()?)?;
/// # Ok(()) }
/// ```
#[derive(Debug)]
pub struct AvcMuxer {
    /// Profile, constraints and level common to the full stream.
    profile: [u8; 3],

    /// Previous picture's unwrapped decode time.
    last: Option<u64>,

    /// Decode time at the last pair of program tables.
    tables: Option<u64>,

    /// The PAT and PMT are sent in pairs, so their counters advance together.
    table_counter: u8,

    /// Next packet containing video data.
    video_counter: u8,

    /// Set until the iterator returns the last packet of this picture.
    pending: bool,
}

impl AvcMuxer {
    /// PID of the program map.
    pub const MAP_PID: u16 = 0x1000;

    /// PID carrying video and the program clock.
    pub const VIDEO_PID: u16 = 0x0100;

    /// The first packet of a picture carries a PCR 200 ms before its DTS.
    /// The following PCR arrives at most 100 ms later, after all its payload.
    pub const LEAD: u64 = 18_000;

    /// Maximum supported interval between decode timestamps, 700 ms.
    /// This bounds clock-only output even on an erroneous timestamp.
    pub const MAX_INTERVAL: u64 = 63_000;

    /// Maximum 90 kHz ticks between adjacent program clock references.
    //~ models itu-t-h222-0#2.7.2
    const INTERVAL: u64 = 9_000;

    /// Choose the AVC profile, constraint flags and level for the entire stream.
    /// These are the three bytes after the SPS NAL header when all sequence
    /// parameter sets signal the same values. The caller verifies conformance
    /// of every picture. The map permits AVC still pictures and uses explicit
    /// timestamps without assuming a fixed frame rate.
    //~ models itu-t-h222-0#2.6.65
    #[must_use]
    pub const fn new(profile: [u8; 3]) -> Self {
        Self {
            profile,
            last: None,
            tables: None,
            table_counter: 0,
            video_counter: 0,
            pending: false,
        }
    }

    /// Emit clock-only packets as needed, then tables when due, then video.
    /// Repeat both tables before each random access point. For large access
    /// units the video PES can omit its length.
    ///
    /// # Errors
    /// An unfinished iterator, missing leading delimiter, first picture
    /// without random access, insufficient clock lead, non-increasing DTS,
    /// a gap larger than [`Self::MAX_INTERVAL`] or a PTS before its DTS
    /// or half a 33-bit period or more after it.
    pub fn packets<'a>(&'a mut self, unit: AvcAccessUnit<'a>) -> Result<AvcPackets<'a>, MuxError> {
        if self.pending {
            return Err(MuxError::Incomplete);
        }
        if !matches!(unit.bytes, [0, 0, 0, 1, 9, kind, _, ..] if kind & 31 == 16) {
            return Err(MuxError::Delimiter);
        }
        if self.last.is_none() && !unit.random_access {
            return Err(MuxError::Start);
        }
        if unit.dts < Self::LEAD {
            return Err(MuxError::Lead);
        }
        if unit.pts < unit.dts || unit.pts - unit.dts >= PesHeader::PERIOD / 2 {
            return Err(MuxError::Presentation);
        }
        let previous = self.last.unwrap_or(unit.dts);
        let gap = unit.dts.saturating_sub(previous);
        if self.last.is_some() && !(1..=Self::MAX_INTERVAL).contains(&gap) {
            return Err(MuxError::Interval);
        }
        let repeat = unit.random_access
            || self
                .tables
                .is_none_or(|last| unit.dts - last >= Self::INTERVAL);
        if repeat {
            self.tables = Some(unit.dts);
        }
        self.last = Some(unit.dts);
        self.pending = true;

        // Split long intervals evenly to avoid a one-tick last interval.
        let steps = gap.div_ceil(Self::INTERVAL).max(1);
        Ok(AvcPackets {
            mux: self,
            unit,
            gap,
            steps,
            step: 1,
            tables: if repeat { 2 } else { 0 },
            start: true,
        })
    }

    /// Emit a final clock reference even for a stream with only one picture.
    ///
    /// # Errors
    /// No picture was submitted or the last iterator was not drained.
    pub fn finish(self) -> Result<[u8; Packet::SIZE], MuxError> {
        if self.pending {
            return Err(MuxError::Incomplete);
        }
        let last = self.last.ok_or(MuxError::Start)?;
        Ok(self.clock(last - Self::LEAD + Self::INTERVAL))
    }

    fn clock(&self, at: u64) -> [u8; Packet::SIZE] {
        wire::clock(self.video_counter.wrapping_sub(1) & 15, at)
    }
}

/// All packets for one picture, borrowing the elementary bytes until consumed.
/// Dropping this before its last packet prevents further output from the muxer.
#[derive(Debug)]
#[must_use = "drain the packets before submitting another picture"]
pub struct AvcPackets<'a> {
    /// Counters for this file.
    mux: &'a mut AvcMuxer,

    /// The unconsumed suffix and the original timestamps.
    unit: AvcAccessUnit<'a>,

    /// Decode time difference from the preceding access unit.
    gap: u64,

    /// Number of intervals between consecutive pictures' PCRs.
    steps: u64,

    /// Next intermediate clock, counting from one.
    step: u64,

    /// Tables still to emit, PAT then PMT.
    tables: u8,

    /// The next video packet will have a PES header and PCR.
    start: bool,
}

impl AvcPackets<'_> {
    /// Number of packets before the program association table, counted
    /// from the next packet this iterator will emit. `None` if there is
    /// no PAT left in this access unit. A PMT always follows the PAT.
    ///
    /// At a random access point, keep the preceding clock-only packets
    /// in the previous segment so the new segment starts with both tables.
    #[must_use]
    pub fn packets_before_pat(&self) -> Option<usize> {
        (self.tables == 2).then(|| self.clocks())
    }

    /// Clock references still needed before the video PES.
    fn clocks(&self) -> usize {
        usize::try_from(self.steps - self.step).expect("at most six clock packets")
    }
}

impl Iterator for AvcPackets<'_> {
    type Item = [u8; Packet::SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        if self.step < self.steps {
            let previous = self.unit.dts - AvcMuxer::LEAD - self.gap;
            let at = previous + self.step * self.gap / self.steps;
            self.step += 1;
            return Some(self.mux.clock(at));
        }
        if self.tables != 0 {
            self.tables -= 1;
            let counter = self.mux.table_counter;
            if self.tables == 1 {
                return Some(wire::association(counter));
            }
            self.mux.table_counter = (counter + 1) & 15;
            return Some(wire::map(counter, self.mux.profile));
        }
        if self.unit.bytes.is_empty() {
            return None;
        }
        let packet = wire::video(&mut self.unit, self.mux.video_counter, self.start);
        self.mux.video_counter = (self.mux.video_counter + 1) & 15;
        self.start = false;
        self.mux.pending = !self.unit.bytes.is_empty();
        Some(packet)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.clocks() + usize::from(self.tables) + wire::count(&self.unit, self.start);
        (n, Some(n))
    }
}

impl ExactSizeIterator for AvcPackets<'_> {}
impl core::iter::FusedIterator for AvcPackets<'_> {}

/// Why an AVC transport stream could not be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MuxError {
    /// An earlier access unit was only partially emitted.
    Incomplete,

    /// A stream must begin with an independently decodable picture.
    Start,

    /// The access unit lacks the required Annex B delimiter.
    Delimiter,

    /// The first DTS leaves no room for the program clock.
    Lead,

    /// The decode time step is unsupported.
    Interval,

    /// The presentation time precedes decoding or is ambiguous after wrap.
    Presentation,
}

impl fmt::Display for MuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Incomplete => "previous AVC packet iterator was not drained",
            Self::Start => "need an initial random access picture",
            Self::Delimiter => "expected a leading AVC access unit delimiter",
            Self::Lead => "DTS must leave 18000 ticks for the program clock",
            Self::Interval => "DTS must increase by 1 to 63000 ticks",
            Self::Presentation => "invalid presentation time relative to DTS",
        })
    }
}

impl core::error::Error for MuxError {}
