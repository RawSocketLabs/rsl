//! MP4 files whose samples say which one they are, and a player that says when it shows which.

use std::{fmt, iter};

use media::media_isobmff::Track as Mp4Track;
use media::media_types::{Edit, Span};
use media::{Kind, Source, Stored};

use crate::clip::{Clip, atom, words};

/// Bytes of a sample of [`Strip::pcm`].
const PCM_FRAME: usize = 4;

/// A file to be made.
#[derive(Clone, Debug)]
pub(crate) struct Movie {
    /// Ticks per second of the clock that edits last on.
    pub(crate) clock: u32,

    pub(crate) tracks: Vec<Strip>,

    /// What `moov` ends with.
    pub(crate) extra: Vec<u8>,
}

/// One of its tracks.
#[derive(Clone)]
pub(crate) struct Strip {
    handler: [u8; 4],

    /// What people know it by.
    pub(crate) name: &'static str,

    entry: Vec<u8>,
    pub(crate) clock: u32,
    pub(crate) samples: Vec<Sample>,

    /// How long each lasts, where it starts, and its speed, as they are stored.
    pub(crate) edits: Vec<[u32; 3]>,

    pub(crate) is_enabled: bool,

    /// Samples in a row in the file.
    in_a_row: usize,

    /// The part of the matrix that turns pictures.
    matrix: [i32; 4],

    /// What `trak` ends with.
    extra: Vec<u8>,

    /// What `stbl` ends with.
    pub(crate) sample_metadata: Vec<u8>,

    /// Another entry, and from which run of samples on they are of that.
    other: Option<(Vec<u8>, usize)>,
}

#[derive(Clone)]
pub(crate) struct Sample {
    pub(crate) duration: u32,

    /// How long after decoding it is presented.
    pub(crate) shift: i32,

    pub(crate) is_key: bool,

    /// It starts with the number of the sample.
    pub(crate) body: Vec<u8>,
}

/// A sample as it is found in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    /// Its number.
    pub(crate) id: u32,

    pub(crate) pts: i64,
    pub(crate) dts: i64,
    pub(crate) lasts: u64,
    pub(crate) is_key: bool,
}

impl Movie {
    pub(crate) fn new(clock: u32, tracks: impl Into<Vec<Strip>>) -> Self {
        Self {
            clock,
            tracks: tracks.into(),
            extra: Vec::new(),
        }
    }

    /// The file, with its index first and the samples of all tracks in turns.
    pub(crate) fn clip(&self) -> Clip {
        let brand = atom(*b"ftyp", b"isom\0\0\x02\0isommp41");
        let mut runs = Vec::new();
        for (track, strip) in self.tracks.iter().enumerate() {
            let mut dts = 0;
            for run in strip.samples.chunks(strip.in_a_row) {
                let nanoseconds = dts * 1_000_000_000 / u64::from(strip.clock);
                runs.push((nanoseconds, track, run));
                dts += run.iter().map(|one| u64::from(one.duration)).sum::<u64>();
            }
        }
        runs.sort_by_key(|&(at, track, _)| (at, track));

        let start = brand.len() + self.moov(&vec![Vec::new(); self.tracks.len()], &runs).len();
        let mut places = vec![Vec::new(); self.tracks.len()];
        let mut content = Vec::new();
        for &(_, track, run) in &runs {
            places[track].push(start + 8 + content.len());
            for sample in run {
                content.extend(&sample.body);
            }
        }
        let moov = self.moov(&places, &runs);
        assert_eq!(brand.len() + moov.len(), start);
        Clip([brand, moov, atom(*b"mdat", &content)].concat())
    }

    /// The index, for runs of samples at these places. If there are none, it is as long as it will be.
    fn moov(&self, places: &[Vec<usize>], runs: &[(u64, usize, &[Sample])]) -> Vec<u8> {
        let matrix = words(&[0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000]);
        let start = words(&[0, 0, 0, self.clock, 0, 0x1_0000, 0x100_0000, 0, 0]);
        let next = u32::try_from(self.tracks.len() + 1).expect("few");
        let mvhd = [&start[..], &matrix, &[0; 24], &words(&[next])].concat();
        let tracks = (1..).zip(&self.tracks).zip(places);
        let tracks = tracks.map(|((id, strip), places)| {
            let count = runs.iter().filter(|(_, track, _)| *track + 1 == id).count();
            let places = places.iter().copied().chain([0]).cycle().take(count);
            strip.trak(id, &places.collect::<Vec<_>>())
        });
        let tracks: Vec<_> = tracks.collect();
        let body = [&atom(*b"mvhd", &mvhd)[..], &tracks.concat(), &self.extra];
        atom(*b"moov", &body.concat())
    }
}

impl Strip {
    /// Pictures that last this long, of which each fifth is a keyframe.
    pub(crate) fn video(clock: u32, durations: impl IntoIterator<Item = u32>) -> Self {
        let size = [160_u16.to_be_bytes(), 90_u16.to_be_bytes()].concat();
        let entry = [&[0; 6][..], &[0, 1], &[0; 16], &size, &[0; 50]].concat();
        let samples = (0..).zip(durations).map(|(id, duration)| Sample {
            duration,
            shift: 0,
            is_key: id % 5 == 0,
            body: Sample::body(id, 20 + id as usize % 7),
        });
        Self::new(*b"vide", atom(*b"avc1", &entry), clock, samples.collect())
    }

    /// Uncompressed sound at 48 kHz: two channels of 16 bits.
    pub(crate) fn pcm(count: u32) -> Self {
        let samples = (0..count).map(|id| Sample::new(id, 1, PCM_FRAME));
        let strip = Self::sound(*b"sowt", 48_000, samples.collect());
        Self {
            in_a_row: 960,
            ..strip
        }
    }

    /// Sound at 48 kHz of another codec, whatever `samples` are.
    pub(crate) fn sound(codec: [u8; 4], clock: u32, samples: Vec<Sample>) -> Self {
        let entry = [&[0; 6][..], &[0, 1], &[0; 8], &[0, 2, 0, 16], &[0; 4]].concat();
        let entry = [entry, words(&[48_000 << 16])].concat();
        Self::new(*b"soun", atom(codec, &entry), clock, samples)
    }

    pub(crate) fn new(handler: [u8; 4], entry: Vec<u8>, clock: u32, samples: Vec<Sample>) -> Self {
        Self {
            handler,
            name: "",
            entry,
            clock,
            samples,
            edits: Vec::new(),
            is_enabled: true,
            in_a_row: 1,
            matrix: [0x1_0000, 0, 0, 0x1_0000],
            extra: Vec::new(),
            other: None,
            sample_metadata: Vec::new(),
        }
    }

    pub(crate) fn with_edits(mut self, edits: &[[u32; 3]]) -> Self {
        self.edits = edits.to_vec();
        self
    }

    /// Presents the samples this many ticks after they are decoded.
    pub(crate) fn shifted(mut self, shifts: impl IntoIterator<Item = i32>) -> Self {
        for (sample, shift) in self.samples.iter_mut().zip(shifts) {
            sample.shift = shift;
        }
        self
    }

    /// Makes only these keyframes.
    pub(crate) fn with_keys(mut self, keys: &[usize]) -> Self {
        for (place, sample) in self.samples.iter_mut().enumerate() {
            sample.is_key = keys.contains(&place);
        }
        self
    }

    /// Makes it be of another codec, with these atoms after the rest of its entry.
    pub(crate) fn with_codec(mut self, codec: [u8; 4], atoms: &[u8]) -> Self {
        self.entry = atom(codec, &[&self.entry[8..], atoms].concat());
        self
    }

    /// Says that its pictures have this size, after [`with_codec`](Self::with_codec) or before.
    pub(crate) fn with_size(mut self, width: u16, height: u16) -> Self {
        let size = [width.to_be_bytes(), height.to_be_bytes()].concat();
        self.entry[32..36].copy_from_slice(&size);
        self
    }

    /// Makes something else of it, such as `tmcd`.
    pub(crate) fn with_handler(mut self, handler: [u8; 4]) -> Self {
        self.handler = handler;
        self
    }

    /// Turns its pictures.
    pub(crate) fn with_matrix(mut self, matrix: [i32; 4]) -> Self {
        self.matrix = matrix;
        self
    }

    /// Goes on with the samples of another track, and what that says of them.
    pub(crate) fn followed_by(mut self, other: Self) -> Self {
        assert_eq!(
            self.samples.len() % self.in_a_row,
            0,
            "they would share a run"
        );
        self.other = Some((other.entry, self.samples.len() / self.in_a_row));
        self.samples.extend(other.samples);
        self
    }

    /// Ends `trak` with these atoms.
    pub(crate) fn with_extra(mut self, atoms: &[u8]) -> Self {
        self.extra = atoms.to_vec();
        self
    }

    fn trak(&self, id: usize, places: &[usize]) -> Vec<u8> {
        let small = |number: usize| u32::try_from(number).expect("small");
        let table =
            |name, count, rows: &[u32]| atom(name, &words(&[&[0, small(count)], rows].concat()));
        let samples = &self.samples;
        let runs: Vec<_> = samples
            .chunk_by(|one, next| one.duration == next.duration)
            .collect();
        let rows = |run: &&[Sample]| [small(run.len()), run[0].duration];
        let durations: Vec<_> = runs.iter().flat_map(rows).collect();
        let mut tables = table(*b"stts", runs.len(), &durations);
        if samples.iter().any(|sample| sample.shift != 0) {
            let shifts = samples
                .iter()
                .flat_map(|one| [1, one.shift.cast_unsigned()]);
            let head = [1 << 24, small(samples.len())];
            let shifts: Vec<_> = head.into_iter().chain(shifts).collect();
            tables.extend(atom(*b"ctts", &words(&shifts)));
        }
        if samples.iter().any(|sample| !sample.is_key) {
            let keys = (1..).zip(samples).filter(|(_, sample)| sample.is_key);
            let keys: Vec<_> = keys.map(|(number, _)| number).collect();
            tables.extend(table(*b"stss", keys.len(), &keys));
        }
        let in_runs = (1..).zip(samples.chunks(self.in_a_row));
        let in_runs = in_runs.flat_map(|(run, samples): (u32, &[Sample])| {
            let others = self.other.as_ref().map_or(usize::MAX, |(_, first)| *first);
            let is_other = run as usize > others;
            [run, small(samples.len()), 1 + u32::from(is_other)]
        });
        tables.extend(table(*b"stsc", places.len(), &in_runs.collect::<Vec<_>>()));
        let sizes: Vec<_> = samples.iter().map(|one| small(one.body.len())).collect();
        let is_even = sizes.iter().all(|size| *size == sizes[0]) && !sizes.is_empty();
        tables.extend(if is_even {
            atom(*b"stsz", &words(&[0, sizes[0], small(sizes.len())]))
        } else {
            atom(
                *b"stsz",
                &words(&[&[0, 0, small(sizes.len())], &sizes[..]].concat()),
            )
        });
        let places: Vec<_> = places.iter().map(|&place| small(place)).collect();
        tables.extend(table(*b"stco", places.len(), &places));

        let other = self.other.as_ref().map(|(entry, _)| &entry[..]);
        let count = words(&[0, 1 + u32::from(other.is_some())]);
        let stsd = [&count[..], &self.entry, other.unwrap_or_default()].concat();
        let stsd = atom(*b"stsd", &stsd);
        let dref = [words(&[0, 1]), atom(*b"url ", &words(&[1]))].concat();
        let dinf = atom(*b"dinf", &atom(*b"dref", &dref));
        let stbl = atom(
            *b"stbl",
            &[stsd, tables, self.sample_metadata.clone()].concat(),
        );
        let hdlr = [
            &[0; 8][..],
            &self.handler,
            &[0; 12],
            self.name.as_bytes(),
            &[0],
        ]
        .concat();
        let mdhd = [words(&[0, 0, 0, self.clock, 0]), vec![0x55, 0xC4, 0, 0]].concat();
        let mdia = [
            atom(*b"mdhd", &mdhd),
            atom(*b"hdlr", &hdlr),
            atom(*b"minf", &[dinf, stbl].concat()),
        ];
        let start = words(&[self.is_enabled.into(), 0, 0, small(id), 0, 0]);
        let [a, b, c, d] = self.matrix.map(i32::cast_unsigned);
        let matrix = words(&[a, b, 0, c, d, 0, 0, 0, 0x4000_0000]);
        let size = words(&[160 << 16, 90 << 16]);
        let tkhd = [&start[..], &[0; 16], &matrix, &size].concat();
        let edits = table(*b"elst", self.edits.len(), self.edits.as_flattened());
        let edits = if self.edits.is_empty() {
            Vec::new()
        } else {
            atom(*b"edts", &edits)
        };
        let mdia = atom(*b"mdia", &mdia.concat());
        let body = [atom(*b"tkhd", &tkhd), edits, mdia, self.extra.clone()];
        atom(*b"trak", &body.concat())
    }
}

/// The same, in a few lines.
impl fmt::Debug for Strip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let codec = String::from_utf8_lossy(&self.entry[4..8]);
        write!(
            f,
            "{codec} at {} Hz: {:?}, edits {:?}",
            self.clock, self.samples, self.edits
        )
    }
}

/// Without its bytes, which would fill many pages.
impl fmt::Debug for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = if self.is_key { ", key" } else { "" };
        write!(f, "{} + {}{key}", self.duration, self.shift)
    }
}

impl Sample {
    pub(crate) fn new(id: u32, duration: u32, size: usize) -> Self {
        Self {
            duration,
            shift: 0,
            is_key: true,
            body: Self::body(id, size),
        }
    }

    fn body(id: u32, size: usize) -> Vec<u8> {
        let mut body = id.to_be_bytes().to_vec();
        body.resize(size, 0xEE);
        body
    }
}

/// The samples of a track of a file, in the order they are decoded.
pub(crate) fn frames(source: &Source, file: &[u8], track: u32) -> Vec<Frame> {
    let Stored::Mp4(stored) = source.stored() else {
        panic!("it is MP4");
    };
    // Only sound that is not compressed has more than one in a packet.
    let is_pcm = &stored.tracks[track as usize].entries[0].codec.0 == b"sowt";
    let mut frames = Vec::new();
    let of_track = stored.samples.iter().filter(|one| one.track == track);
    for packet in of_track.flat_map(|samples| samples.packets()) {
        let (pts, dts) = packet.pts.zip(packet.dts).expect("times");
        let lasts = packet.duration.expect("a duration");
        let range = packet.payload.ranges().next().expect("bytes");
        let place = |at: u64| usize::try_from(at).expect("small");
        let bytes = &file[place(range.start)..place(range.end)];
        let size = if is_pcm { PCM_FRAME } else { bytes.len() };
        let each = lasts / (bytes.len() / size) as u64;
        for (nth, body) in (0..).zip(bytes.chunks(size)) {
            let id = u32::from_be_bytes(*body.first_chunk().expect("four bytes"));
            let after = i64::try_from(nth * each).expect("small");
            frames.push(Frame {
                id,
                pts: pts + after,
                dts: dts + after,
                lasts: each,
                is_key: packet.key,
            });
        }
    }
    frames
}

/// How many of them are in a file that ends after `size` bytes.
pub(crate) fn whole_frames(source: &Source, size: u64, track: u32) -> usize {
    let Stored::Mp4(stored) = source.stored() else {
        panic!("it is MP4");
    };
    let is_pcm = &stored.tracks[track as usize].entries[0].codec.0 == b"sowt";
    let of_track = stored.samples.iter().filter(|one| one.track == track);
    let packets = of_track.flat_map(|samples| samples.packets());
    let is_there = |range: &std::ops::Range<u64>| range.end <= size;
    let there = packets.take_while(|packet| packet.payload.ranges().all(|range| is_there(&range)));
    let bytes = there.map(|packet| usize::try_from(packet.payload.stored_len()).expect("small"));
    if is_pcm {
        bytes.sum::<usize>() / PCM_FRAME
    } else {
        bytes.count()
    }
}

/// A number of ticks to work out times with.
#[expect(clippy::cast_precision_loss, reason = "the files are short")]
pub(crate) fn float(ticks: impl Into<i128>) -> f64 {
    ticks.into() as f64
}

/// How long something lasts in seconds, whatever the clock.
pub(crate) fn seconds(span: Span) -> f64 {
    float(span.ticks) / f64::from(span.clock.ticks_per_second())
}

/// Whether the same frame is on, or none, from one time to another. Looks every half a millisecond, as the
/// shortest edits here take one.
pub(crate) fn is_steady(on: impl Fn(f64) -> Option<u32>, from: f64, to: f64) -> bool {
    let first = on(from);
    let times = iter::successors(Some(from), |time| Some(time + 0.000_5));
    let is_same = |time| on(time) == first;
    times.take_while(|&time| time < to).all(is_same) && is_same(to)
}

/// Plays one track in the plainest way.
pub(crate) struct Player {
    clock: f64,
    edits: Vec<Edit>,

    /// When each frame starts, in ticks, and its number. In that order.
    frames: Vec<(i64, u32)>,

    /// When the last of them ends. A picture stays if an edit is longer.
    end: f64,

    is_sound: bool,
}

impl Player {
    pub(crate) fn new(source: &Source, file: &[u8], track: u32) -> Self {
        let Stored::Mp4(stored) = source.stored() else {
            panic!("it is MP4");
        };
        let Mp4Track { timing, .. } = &stored.tracks[track as usize];
        let frames = frames(source, file, track);
        let end = |frame: &Frame| frame.pts.checked_add_unsigned(frame.lasts);
        let end = frames.iter().filter_map(end).max().unwrap_or(0);
        let mut frames: Vec<_> = frames.iter().map(|frame| (frame.pts, frame.id)).collect();
        frames.sort_unstable();
        Self {
            clock: timing.clock.ticks_per_second().into(),
            edits: timing.edits.clone(),
            frames,
            end: float(end),
            is_sound: source.tracks()[track as usize].kind == Kind::Audio,
        }
    }

    /// When the last picture ends if no edits say so, in seconds.
    pub(crate) fn end_without_edits(&self) -> Option<f64> {
        self.edits.is_empty().then_some(self.end / self.clock)
    }

    /// Which frame it shows this many seconds after it was started, if any.
    pub(crate) fn on(&self, time: f64) -> Option<u32> {
        if time < 0.0 && !self.edits.is_empty() {
            return None;
        }
        let mut left = time;
        for edit in &self.edits {
            let length = edit.length().map_or(f64::INFINITY, seconds);
            if left < length {
                return match *edit {
                    Edit::Empty(_) => None,
                    Edit::Hold { at, .. } => self.at(float(at)),
                    Edit::Play { start, length } => {
                        let ticks = float(start) + left * self.clock;
                        // One without a length ends with the track.
                        let is_on = length.is_some() || ticks < self.end;
                        is_on.then(|| self.at(ticks))?
                    }
                    Edit::Scaled { start, rate, .. } => {
                        let speed = f64::from(rate) / 65_536.0;
                        self.at(float(start) + left * speed * self.clock)
                    }
                };
            }
            left -= length;
        }
        let ticks = time * self.clock;
        let is_all = self.edits.is_empty() && ticks < self.end;
        is_all.then(|| self.at(ticks))?
    }

    /// Which frame is on at a time in ticks, before edits.
    fn at(&self, ticks: f64) -> Option<u32> {
        let next = self.frames.partition_point(|&(pts, _)| float(pts) <= ticks);
        let is_over = self.is_sound && ticks >= self.end;
        let last = next.checked_sub(1).filter(|_| !is_over)?;
        Some(self.frames[last].1)
    }
}
