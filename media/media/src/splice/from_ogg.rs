//! The sound of an Ogg file, as that of one that lists its packets.

mod timeline;

use media_ogg::{Event, Reader, Reason, Step};
use media_opus::{Head, Packet as OpusPacket, RATE};
use media_types::{Clock, Edit, Packet, Span, Track as Timing};

use self::timeline::Timeline;
use super::packets::Packets;
use super::{Splice, Strand};
use crate::exact::Exact;
use crate::input::Input;
use crate::{ErrorKind, Ogg, Refusal, Source};

/// An Ogg file whose sound is to be decoded.
pub(crate) struct FromOgg<'a> {
    pub(crate) source: &'a Source,
    pub(crate) stored: &'a Ogg,
}

/// An Ogg file of which the packets of one track were found.
pub(crate) struct LaidOut {
    /// When each track is on. The packets of the others were not looked at.
    timings: Vec<Timing>,

    /// The index of the one whose packets these are.
    index: u32,
    packets: Vec<Packet>,

    /// The places of those that stand for others that are missing.
    missing: Vec<usize>,

    /// Whether that says that it ends where it does.
    pub(crate) has_ended: bool,

    pub(crate) is_damaged: bool,

    /// Where another file starts.
    pub(crate) next_file: Option<u64>,

    /// Where something else than pages starts that goes on to the end of the file, once the stream has ended.
    pub(crate) trailing: Option<u64>,
}

impl LaidOut {
    /// The same as the source of a new file. `source` is what it was made of.
    pub(crate) fn splice<'a>(&'a self, source: &'a Source) -> Splice<'a> {
        let strands = self.timings.iter().zip(0..).map(|(timing, index)| {
            let (packets, missing) = if index == self.index {
                (&self.packets[..], &self.missing[..])
            } else {
                (&[][..], &[][..])
            };
            Strand {
                timing,
                enabled: true,
                packets: Packets::Whole { packets, missing },
                unheard: 0,
            }
        });
        let mut splice = Splice::of_made(strands.collect(), source.tracks(), source.size());
        // Starts were counted from there, even if none is zero as that of another track is not known.
        splice.start = Some(Exact::ZERO);
        splice
    }
}

impl FromOgg<'_> {
    /// Most packets that are kept in memory, at about a gigabyte.
    const MOST: usize = (1 << 30) / size_of::<Packet>();

    /// Bytes at the start of a packet that tell a header from sound.
    const START: u64 = 8;

    /// Goes through the file for the packets of the track with this index, which is one of Opus.
    pub(crate) fn lay_out(
        &self,
        index: u32,
        head: &Head,
        mut file: Input<'_>,
    ) -> Result<LaidOut, ErrorKind> {
        let mut streams = self.stored.tracks();
        let stream = streams.nth(index as usize).ok_or(ErrorKind::Changed)?;
        let mut timeline = Timeline::new(index);
        let mut count = 0;
        let mut is_damaged = false;
        let mut next_file = None;
        let mut trailing = None;
        let mut reader = Reader::new(file.len);
        loop {
            let event = match reader.read(file.at, &file.bytes) {
                Ok(Step::Event(event)) => event,
                Ok(Step::Need(range)) => {
                    file.fetch(range)?;
                    continue;
                }
                Ok(Step::Done) => break,
                Err(_) => {
                    // What there is before that can still be played.
                    is_damaged = true;
                    break;
                }
            };
            if matches!(event, Event::Page(_) | Event::NextFile { .. }) {
                // Then it was something damaged between them.
                is_damaged |= trailing.take().is_some();
            }
            match event {
                Event::Page(page) if page.stream == stream.stream.index => {
                    let mut sounds = Vec::with_capacity(page.packets.len());
                    for packet in &page.packets {
                        let start = file.start_of(packet, Self::START)?;
                        if count > 0 && !stream.is_header(count, &start) {
                            sounds.push((packet.clone(), OpusPacket::samples_of(&start).ok()));
                        }
                        count += 1;
                    }
                    if timeline.len() + sounds.len() > Self::MOST {
                        return Err(ErrorKind::refused(None, Refusal::TooManyFrames));
                    }
                    timeline.add(&page, sounds);
                }
                Event::NextFile { at } => {
                    next_file = Some(at);
                    break;
                }
                Event::Skipped(skipped)
                    if skipped.reason == Reason::NoPage && timeline.has_ended() =>
                {
                    trailing = trailing.or(Some(skipped.range.start));
                }
                Event::Skipped(_) => is_damaged = true,
                _ => {}
            }
        }

        let found = timeline.finish();
        let timings = self.stored.tracks().zip(self.source.tracks());
        let timings = timings.map(|(stream, track)| {
            // Where nobody knows what a stream counts, a cut is made to the nanosecond.
            let mut timing = Timing::new(stream.clock().unwrap_or(Clock::NANOSECONDS));
            if track.index == index {
                let wait = track.start.filter(|start| start.ticks > 0);
                let wait = wait.map(|start| Span::new(start.ticks.unsigned_abs(), start.clock));
                timing.edits.extend(wait.map(Edit::Empty));
                timing.edits.push(Self::played(head, found.cut));
            }
            timing
        });
        Ok(LaidOut {
            timings: timings.collect(),
            index,
            packets: found.packets,
            missing: found.missing,
            has_ended: found.has_ended,
            is_damaged: is_damaged || found.is_damaged,
            next_file,
            trailing,
        })
    }

    /// What of the decoded sound is played: all from the first sample that the header does not say to drop, up to where
    /// the stream is cut, if it is.
    fn played(head: &Head, cut: Option<i64>) -> Edit {
        let start = i64::from(head.skip);
        let length = cut.map(|cut| {
            let samples = u64::try_from(cut - start).unwrap_or(0);
            Span::new(samples, Clock::per_second(RATE))
        });
        Edit::Play { start, length }
    }
}
