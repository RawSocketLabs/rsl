//! Direct, continuous Opus RTP from one Ogg logical stream.
//! The export path must account for every sample. A decoder may instead
//! conceal gaps or round page positions when recovering damaged input.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::time::Duration;

use media_ogg::{Event, Page, Reader, Step};
use media_opus::{Family, Head, Packet, RATE};
use rtp::{Header, Prepared, Sender};

use super::tags::Tags;
use super::{Coding, OggStream};
use crate::input::Input;
use crate::origin::{Origin, Spool};
use crate::{Action, Error, ErrorKind, Selection, Stored};

/// One checked Ogg Opus track for continuous, single-stream RTP.
/// Each send reads the same private spool from the beginning. No Ogg
/// headers or tags are sent and no packet is decoded or re-encoded.
#[derive(Clone, Debug)]
#[must_use = "call send_opus to deliver the prepared stream"]
pub struct OpusStream {
    /// Original file identity for the same checks as a copy plan.
    from: Origin,

    /// Selected track index in the source.
    track: u32,

    /// Mono or stereo output requested by the identification header.
    channels: u8,

    /// Samples hidden at the beginning by the identification header.
    skip: u16,

    /// Exact encoded duration, tail trim and datagram requirement.
    audio: Audio,

    /// Explicit permission to send samples outside the audible interval.
    include_trimmed: bool,

    /// Packet lengths, sample counts and original Opus payloads.
    spool: Spool,
}

/// What has been checked on the 48 kHz clock so far.
#[derive(Clone, Debug, Default)]
struct Audio {
    /// Number of complete audio packets.
    packets: u64,

    /// Duration of those packets, before either trim.
    samples: u64,

    /// Earliest granule position, inferred from the first completed packets.
    origin: Option<u64>,

    /// Samples past the final granule position. Present only after EOS.
    tail: Option<u64>,

    /// Largest complete packet including the fixed RTP header.
    minimum: u16,

    /// At least one packet actually carries two channels.
    stereo: bool,
}

impl Audio {
    /// Validate the framing and count all encoded samples, even ones Ogg hides.
    //~ models rfc7587#4.2
    fn packet(&mut self, bytes: &[u8], channels: u8) -> Result<u16, ErrorKind> {
        let bad = || ErrorKind::OpusRtpPacket(self.packets);
        let packet = Packet::read(bytes).map_err(|_| bad())?;
        if packet.frames().any(<[u8]>::is_empty) {
            return Err(bad());
        }

        // A mono output can downmix a stereo packet. Copying it to RTP
        // would expose a second channel that Ogg never asked to play.
        if channels == 1 && packet.is_stereo() {
            return Err(ErrorKind::OpusRtpMapping);
        }
        self.stereo |= packet.is_stereo();
        let samples = u16::try_from(packet.samples()).expect("at most 120 ms");
        self.samples = self
            .samples
            .checked_add(u64::from(samples))
            .ok_or(ErrorKind::TimeRange)?;
        self.packets += 1;
        self.minimum = self
            .minimum
            .max(u16::try_from(bytes.len() + Header::SIZE).expect("bounded payload"));
        Ok(samples)
    }

    /// The first page may start above zero. Thereafter every completed
    /// packet must be accounted for, except for a trim on the final page.
    //~ models rfc7845#4.4
    //~ models rfc7845#4.5
    fn finish_page(&mut self, previous: u64, page: &Page) -> Result<(), ErrorKind> {
        if self.samples == previous {
            // No packet ends on a continuation or an empty page. A nil
            // EOS may repeat the last position but cannot trim it.
            //~ models rfc3533#4
            //~ models rfc3533#6
            if page.is_last {
                let origin = self.origin.ok_or(ErrorKind::OpusRtpTiming)?;
                if page.goes_on
                    || page
                        .position
                        .is_some_and(|n| n.checked_sub(origin) != Some(previous))
                {
                    return Err(ErrorKind::OpusRtpTiming);
                }
                self.tail = Some(0);
            } else if page.position.is_some() {
                return Err(ErrorKind::OpusRtpTiming);
            }
            return Ok(());
        }
        let position = page
            .position
            .filter(|&n| i64::try_from(n).is_ok())
            .ok_or(ErrorKind::OpusRtpTiming)?;
        let origin = *self
            .origin
            .get_or_insert(position.saturating_sub(self.samples));
        let kept = position
            .checked_sub(origin)
            .ok_or(ErrorKind::OpusRtpTiming)?;
        if page.is_last {
            if page.goes_on || !(previous..=self.samples).contains(&kept) {
                return Err(ErrorKind::OpusRtpTiming);
            }
            self.tail = Some(self.samples - kept);
        } else if kept != self.samples {
            return Err(ErrorKind::OpusRtpTiming);
        }
        Ok(())
    }
}

impl Selection<'_> {
    /// Prepare one complete Ogg Opus track for RTP without transcoding.
    /// Scans all pages and stages the selected packets in a private temporary file.
    /// Check [`OpusStream::pre_skip`] and [`OpusStream::end_trim`] before sending.
    ///
    /// # Errors
    /// Requires a continuous mono or stereo stream, mapping family zero, zero
    /// output gain, valid comment lengths and UTF-8, intact packet framing and
    /// exact page positions. Caps the comment header at 120 MiB. Refuses
    /// cuts, missing frames, packets over 61,440 bytes, chained streams and
    /// a wholly trimmed selection. Checks packet framing without decoding audio.
    pub fn prepare_opus(&self) -> Result<OpusStream, Error> {
        OpusStream::prepare(self)
            .map_err(|kind| Error::new(Action::Stream, self.source().origin().name(), kind))
    }
}

impl OpusStream {
    /// Ticks per second of the session clock, independent of the input rate.
    pub const CLOCK_RATE: u32 = RATE;

    fn prepare(selection: &Selection<'_>) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (Stored::Ogg(stored), &[track], None) =
            (source.stored(), indices.as_slice(), selection.range)
        else {
            return Err(ErrorKind::OpusRtpInput);
        };
        let stream = stored
            .tracks()
            .nth(track as usize)
            .ok_or(ErrorKind::OpusRtpInput)?;
        let Coding::Opus(Ok(head)) = &stream.coding else {
            return Err(ErrorKind::OpusRtpInput);
        };
        if head.family() != Family::Stereo || head.gain != 0 {
            return Err(ErrorKind::OpusRtpMapping);
        }
        // A tail probe may land inside a packet containing another Ogg
        // page. Only the full scan can distinguish it from a chained file.
        let from = source.origin().clone();
        let mut input = Input::new(from.open()?, source.size(), 1 << 18);
        let mut out = BufWriter::new(tempfile::tempfile_in(Spool::folder())?);
        let staged = Self::stage(&mut input, stream, head, &mut out);
        from.check(input.reading())?;
        let audio = staged?;
        let tail = audio.tail.ok_or(ErrorKind::OpusRtpTiming)?;
        if audio.samples - tail <= u64::from(head.skip) {
            return Err(ErrorKind::NothingPlays);
        }
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        Ok(Self {
            from,
            track,
            channels: head.channels(),
            skip: head.skip,
            audio,
            include_trimmed: false,
            spool: Spool::from_file(file),
        })
    }

    /// Require both header page breaks and consume exactly those two packets.
    /// In particular, never classify a later payload by its first eight bytes.
    //~ models rfc7845#3
    fn stage(
        input: &mut Input<'_>,
        stream: &OggStream,
        head: &Head,
        out: &mut impl Write,
    ) -> Result<Audio, ErrorKind> {
        let mut reader = Reader::new(input.len);
        let mut headers = 0;
        let mut audio = Audio::default();
        loop {
            let page = match reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.fetch(range)?;
                    continue;
                }
                Ok(Step::Done) => return Ok(audio),
                Ok(Step::Event(Event::Stream(_))) => continue,
                Ok(Step::Event(Event::Page(page))) if page.stream != stream.stream.index => {
                    continue;
                }
                Ok(Step::Event(Event::Page(page))) => page,
                _ => return Err(ErrorKind::OpusRtpTiming),
            };
            if page.is_after_gap || page.is_after_broken || audio.tail.is_some() {
                return Err(ErrorKind::OpusRtpTiming);
            }
            if headers < 2 {
                if headers == 1
                    && page.packets.is_empty()
                    && page.goes_on
                    && !page.is_last
                    && page.position.is_none()
                {
                    continue;
                }
                let [packet] = page.packets.as_slice() else {
                    return Err(ErrorKind::OpusRtpTiming);
                };
                if page.position != Some(0) || page.goes_on || page.is_last {
                    return Err(ErrorKind::OpusRtpTiming);
                }
                if headers == 0 {
                    // A complete first page bounds the ID header. Compatible
                    // minor versions may extend it beyond the known fields.
                    //~ models rfc7845#5.1
                    let bytes = input.start_of(packet, packet.stored_len())?;
                    if Head::read(&bytes).as_ref() != Ok(head) {
                        return Err(ErrorKind::OpusRtpInput);
                    }
                } else {
                    Tags::check(input, packet)?;
                }
                headers += 1;
                continue;
            }
            let before = audio.samples;
            for packet in &page.packets {
                let size = packet.stored_len();
                if size > u64::from(OggStream::OPUS_PACKET_BYTES) {
                    return Err(ErrorKind::OpusRtpPacket(audio.packets));
                }
                let bytes = input.start_of(packet, size)?;
                let samples = audio.packet(&bytes, head.channels())?;
                let length = u16::try_from(size).expect("bounded payload");
                out.write_all(&length.to_be_bytes())?;
                out.write_all(&samples.to_be_bytes())?;
                out.write_all(&bytes)?;
            }
            audio.finish_page(before, &page)?;
        }
    }

    /// Original audio track index.
    #[must_use]
    pub const fn track(&self) -> u32 {
        self.track
    }

    /// Output channels in the Ogg stream. SDP always uses `opus/48000/2`.
    #[must_use]
    pub const fn channels(&self) -> u8 {
        self.channels
    }

    /// Whether any packet is coded in stereo, for SDP `sprop-stereo`.
    #[must_use]
    pub const fn has_stereo(&self) -> bool {
        self.audio.stereo
    }

    /// Number of original audio packets. Each occupies one RTP datagram.
    #[must_use]
    pub const fn packets(&self) -> u64 {
        self.audio.packets
    }

    /// Samples per channel on the wire, including both trims, at 48 kHz.
    #[must_use]
    pub const fn encoded_samples(&self) -> u64 {
        self.audio.samples
    }

    /// Leading samples per channel that a file player would discard.
    #[must_use]
    pub const fn pre_skip(&self) -> u16 {
        self.skip
    }

    /// Trailing samples per channel that a file player would discard.
    #[must_use]
    pub fn end_trim(&self) -> u64 {
        self.audio.tail.unwrap_or_default()
    }

    /// Permit transmission of samples suppressed at the beginning or end
    /// of this file. These can contain real audio from before or after a cut.
    /// This affects only this stream, leaving its trim counts available.
    pub const fn include_trimmed(mut self) -> Self {
        self.include_trimmed = true;
        self
    }

    /// Size of the largest packet plus the fixed RTP header, excluding UDP and IP.
    #[must_use]
    pub const fn minimum_datagram_bytes(&self) -> u16 {
        self.audio.minimum
    }

    /// Send a continuous Opus stream on the 48 kHz clock. Each callback
    /// gets a deadline relative to the first packet and the datagram to
    /// transmit. Supply random starting values for a real session. The
    /// callback owns the clock, transmission and RTCP reports. Return
    /// success only after transmitting the whole datagram.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// use media::{Kind, rtp};
    ///
    /// let audio = media::open("talk.opus")?.only(Kind::Audio).prepare_opus()?;
    /// println!("Ogg hides {} samples at start and {} at end", audio.pre_skip(), audio.end_trim());
    /// // This receiver may have all the samples, including the hidden ones.
    /// let audio = audio.include_trimmed();
    /// let mut sender = rtp::Sender::new(7, 19);
    /// audio.send_opus(&mut sender, 111, 9000, 1328, |_, packet| {
    ///     assert!(!rtp::Packet::decode(packet.bytes()).unwrap().header.marker);
    ///     Ok(())
    /// })?;
    /// assert_eq!(u64::from(sender.packet_count()), audio.packets());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Refuses a payload type outside 96 to 127, a budget below
    /// [`Self::minimum_datagram_bytes`] or hidden samples without explicit
    /// [permission](Self::include_trimmed) before calling the callback.
    /// Also fails on a source change, a read error or a callback error.
    /// Only confirmed packets advance the sender. Each invocation starts
    /// with the first packet.
    //~ models rfc7587#4.1
    //~ models rfc3551#4.1
    pub fn send_opus(
        &self,
        sender: &mut Sender,
        payload_type: u8,
        initial_timestamp: u32,
        datagram_bytes: u16,
        send: impl FnMut(Duration, &Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), Error> {
        let failed = |kind| Error::new(Action::Stream, self.from.name(), kind);
        if !(96..=127).contains(&payload_type) {
            return Err(failed(ErrorKind::OpusPayloadType(payload_type)));
        }
        if datagram_bytes < self.minimum_datagram_bytes() {
            return Err(failed(ErrorKind::OpusBudget {
                needed: self.minimum_datagram_bytes(),
                available: datagram_bytes,
            }));
        }
        if !self.include_trimmed && (self.skip != 0 || self.end_trim() != 0) {
            return Err(failed(ErrorKind::OpusTrimmed {
                before: self.skip,
                after: self.end_trim(),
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
        let capacity = usize::from(self.minimum_datagram_bytes());
        let mut bytes = vec![0; capacity - Header::SIZE];
        let mut out = Vec::with_capacity(capacity);
        let mut due = Duration::ZERO;
        for _ in 0..self.packets() {
            let mut header = [0; 4];
            input.read_exact(&mut header)?;
            let [a, b, c, d] = header;
            let length = usize::from(u16::from_be_bytes([a, b]));
            let samples = u16::from_be_bytes([c, d]);
            let payload = bytes.get_mut(..length).ok_or(ErrorKind::OpusRtpTiming)?;
            input.read_exact(payload)?;

            // No silence suppression. Every duration is a multiple of
            // 120 samples (2.5 ms), so integer microseconds are exact.
            let packet =
                sender.prepare_payload(payload_type, timestamp, false, payload, &mut out)?;
            send(due, &packet)?;
            packet.sent();
            timestamp = timestamp.wrapping_add(u32::from(samples));
            due += Duration::from_micros(u64::from(samples) * 1_000_000 / u64::from(RATE));
        }
        Ok(())
    }
}
