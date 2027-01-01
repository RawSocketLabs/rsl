//! Copy a complete AVC track to MPEG-TS or directly to RTP.
//! The prepared bytes live on disk so the plan can be inspected and replayed.

mod avc;
mod fragments;
mod segments;
mod stream;
mod timing;

use std::io::{BufWriter, Seek, Write};
use std::time::Duration;

use media_isobmff::{Code, Entry, Language};
use media_mpegts::{AvcAccessUnit, AvcMuxer};
use media_types::{Packing, Segments};

use self::avc::Avc;
use self::segments::Segmenter;
pub use self::stream::AvcStream;
use self::timing::Timing;
use super::Remuxed;
use super::losses::Losses;
use crate::input::Input;
use crate::origin::Spool;
use crate::output::Output;
use crate::plan::Prepared;
use crate::splice::Splice;
use crate::splice::lane::Lane;
use crate::survey::MOST;
use crate::thumbnail::View;
use crate::{
    Caveat, Container, ErrorKind, Kind, Mp4, Note, Plan, Refusal, Selection, Source, Stored,
};

/// The transport stream adds clock lead and has its own timing constraints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// One program, optionally segmented for HLS.
    Program,

    /// Non-interleaved H.264, with one sampling time per access unit.
    Rtp,
}

/// Keep encrypted or otherwise packed video distinct from a codec mismatch.
fn check_entry(entry: &Entry, track: u32) -> Result<(), ErrorKind> {
    match entry.packing {
        Packing::Whole => {}
        Packing::Encrypted => return Err(ErrorKind::refused(Some(track), Refusal::Encrypted)),
        _ => return Err(ErrorKind::refused(Some(track), Refusal::Packed)),
    }
    if entry.codec == Code(*b"avc1") {
        Ok(())
    } else {
        Err(ErrorKind::TransportInput)
    }
}

/// Validate each original sample before reframing it or trusting the
/// byte ranges of the new movie. Repeated chunk offsets can otherwise
/// multiply a small input many times.
fn check_picture(
    movie: &Mp4,
    packet: &media_types::Packet,
    remaining: &mut u64,
) -> Result<(), Refusal> {
    let mut ranges = packet.payload.ranges();
    let Some(range) = ranges.next().filter(|_| ranges.len() == 0) else {
        return Err(Refusal::DamagedVideo);
    };
    if !movie.contains_media(&range) {
        return Err(Refusal::DamagedVideo);
    }
    *remaining = remaining
        .checked_sub(range.end - range.start)
        .ok_or(Refusal::DamagedVideo)?;
    Ok(())
}

/// A checked track and the state needed to visit its pictures in decode order.
struct Video<'a> {
    /// Keep the original identity check around all reads.
    source: &'a Source,

    /// Complete sample table of the selected track.
    lane: Lane<'a>,

    /// One shift for both PTS and DTS.
    times: Timing,

    /// Configuration, previous slice and reusable access unit.
    avc: Avc<'a>,

    /// Open source and window of recent sample bytes.
    input: Input<'a>,

    /// Metadata left behind and the timestamp shift.
    caveats: Vec<Caveat>,
}

impl<'a> Video<'a> {
    fn new(selection: &Selection<'a>, target: Target) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let indices = selection.indices()?;
        let (Stored::Mp4(stored), &[track]) = (source.stored(), indices.as_slice()) else {
            return Err(ErrorKind::TransportInput);
        };
        if selection.range.is_some() {
            return Err(ErrorKind::TransportRange);
        }
        let index = track as usize;
        let video = &stored.tracks[index];
        if video.handler != Code::VIDE {
            return Err(ErrorKind::TransportInput);
        }
        let refused = |why: Refusal| ErrorKind::refused(Some(track), why);
        if video.entries.iter().any(|entry| entry.external) {
            return Err(refused(Refusal::External));
        }
        let count = stored.clear_sample_count(track)?;
        if count > MOST as u64 {
            return Err(refused(Refusal::TooManyFrames));
        }
        let splice = Splice::of_mp4(stored, source.tracks(), source.size());
        let lane = splice.lane(index);
        if source.is_damaged() || count != lane.available as u64 {
            return Err(refused(Refusal::DamagedVideo));
        }
        let times = Timing::of(&lane, target, stored).map_err(refused)?;
        let (view, entry) = View::flat_mp4(stored, index, times.setup).map_err(refused)?;
        check_entry(entry, track)?;
        let avc = Avc::from_entry(entry, &view, target == Target::Program).map_err(refused)?;
        let (file, moov) = Plan::moov(source, stored)?;
        let input = Input::new(file, source.size(), 1 << 18);
        let mut caveats = losses(source, stored, &moov, &lane, entry);
        caveats.push(times.caveat(track));

        Ok(Self {
            source,
            lane,
            times,
            avc,
            input,
            caveats,
        })
    }

    /// Validate and reframe each sample before passing it to the destination.
    /// Keep only the current picture and report any source change even on error.
    fn visit(
        &mut self,
        mut accept: impl FnMut(AvcAccessUnit<'_>, u64) -> Result<(), ErrorKind>,
    ) -> Result<(), ErrorKind> {
        let track = self.lane.described.index;
        let refused = |why: Refusal| ErrorKind::refused(Some(track), why);
        let result = self.lane.packets().try_for_each(|packet| {
            let (pts, dts, duration) = self.times.stamps(&packet).map_err(refused)?;
            let mut ranges = packet.payload.ranges();
            let Some(range) = ranges.next().filter(|_| ranges.len() == 0) else {
                return Err(refused(Refusal::DamagedVideo));
            };
            let bytes = range.end - range.start;
            if bytes > Input::LARGEST_FRAME {
                return Err(refused(Refusal::LargeFrame { bytes }));
            }
            let picture = self
                .avc
                .picture(self.input.get(range)?, pts, dts)
                .map_err(refused)?;
            accept(picture, duration)
        });
        self.source.origin().check(self.input.reading())?;
        result
    }
}

impl Plan<Container> {
    /// With an interval, also record the locations and times of HLS boundaries.
    pub(crate) fn transport(
        selection: &Selection<'_>,
        interval: Option<Duration>,
    ) -> Result<(Self, Segments), ErrorKind> {
        let mut video = Video::new(selection, Target::Program)?;
        let track = video.lane.described.index;
        let refused = |why| ErrorKind::refused(Some(track), why);
        let mut out = BufWriter::new(tempfile::tempfile_in(Spool::folder())?);
        let mut segments = interval.map(|target| Segmenter::new(target, video.times.first));
        let mut mux = AvcMuxer::new(video.avc.profile);
        video.visit(|picture, _| {
            let packets = mux.packets(picture).map_err(refused)?;
            if let Some(layout) = segments.as_mut() {
                layout.push(picture, &packets);
            }
            for packet in packets {
                out.write_all(&packet)?;
            }
            Ok(())
        })?;
        out.write_all(&mux.finish().map_err(refused)?)?;
        let bytes = out.stream_position()?;
        let spool = Spool::from_file(
            out.into_inner()
                .map_err(std::io::IntoInnerError::into_error)?,
        );
        let made = Remuxed {
            output: Output::contiguous(bytes),
            tracks: vec![track],
            range: None,
            to_end: true,
            hidden: Vec::new(),
            caveats: video.caveats,
        };
        let plan = Self::prepared(
            video.source,
            made,
            Prepared::Copied(spool),
            Container::MpegTs,
        )?;
        let layout =
            segments.map_or_else(Segments::default, |s| s.finish(bytes, video.times.duration));
        Ok((plan, layout))
    }
}

/// Include metadata from fragments as well as the main movie header.
fn losses(
    source: &Source,
    stored: &Mp4,
    moov: &[u8],
    lane: &Lane<'_>,
    entry: &Entry,
) -> Vec<Caveat> {
    let track = &stored.tracks[lane.described.index as usize];
    let mut losses = Losses::new(stored, moov);
    losses.movie(stored, false);
    let unused = entry.atoms.iter().filter(|atom| atom.code != Code::AVCC);
    for atom in track.other.iter().chain(lane.all.other()).chain(unused) {
        losses.atom(atom, Kind::Video);
    }
    if super::track_name(&track.handler_name).is_some() {
        losses.notes.not_read("track name".into(), track.atom.at);
    }
    if !track.enabled {
        losses.notes.not_read("disabled flag".into(), track.atom.at);
    }
    if !matches!(track.language, Language::Unspecified) && track.language.as_str() != Some("und") {
        losses.notes.not_read("language".into(), track.atom.at);
    }
    let omitted = losses.notes.finish().into_iter().filter_map(Note::lost);
    Plan::outside(source, stored).chain(omitted).collect()
}
