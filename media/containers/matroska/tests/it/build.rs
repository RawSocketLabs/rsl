//! Writes elements.

use media_matroska::Id;

pub(crate) type Bytes = Vec<u8>;

/// Joins parts into one run of bytes.
macro_rules! bytes {
    ($($part:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut all: Vec<u8> = Vec::new();
        $(all.extend_from_slice($part.as_ref());)*
        all
    }};
}
pub(crate) use bytes;

fn id_bytes(id: Id) -> Bytes {
    let all = id.get().to_be_bytes();
    let unused = all.iter().take_while(|&&byte| byte == 0).count();
    all[unused..].to_vec()
}

/// An element whose size takes one byte, or eight if it has to.
pub(crate) fn el(id: Id, body: impl AsRef<[u8]>) -> Bytes {
    let body = body.as_ref();
    match u8::try_from(body.len()) {
        Ok(len @ 0..=126) => bytes![id_bytes(id), [0x80 | len], body],
        _ => sized(id, body.len() as u64, body),
    }
}

/// An element that claims to be `size` bytes long.
pub(crate) fn sized(id: Id, size: u64, body: impl AsRef<[u8]>) -> Bytes {
    bytes![id_bytes(id), (size | 1 << 56).to_be_bytes(), body]
}

/// An element whose size is left open.
pub(crate) fn open(id: Id, body: impl AsRef<[u8]>) -> Bytes {
    bytes![id_bytes(id), [0xFF], body]
}

/// An unsigned integer element.
pub(crate) fn uint(id: Id, value: u64) -> Bytes {
    el(id, value.to_be_bytes())
}

pub(crate) fn ebml() -> Bytes {
    el(Id::EBML, el(Id::DOC_TYPE, "matroska"))
}

/// Info with ticks of one millisecond, given by leaving the scale out.
pub(crate) fn info() -> Bytes {
    el(Id::INFO, el(Id::MUXING_APP, "test"))
}

/// The elements a track must have, for a video track with this number.
pub(crate) fn track(number: u64) -> Bytes {
    bytes![
        uint(Id::TRACK_NUMBER, number),
        uint(Id::TRACK_UID, 72 + number),
        uint(Id::TRACK_TYPE, 1),
        el(Id::CODEC_ID, "V_AV1"),
    ]
}

/// Tracks with a single entry.
pub(crate) fn tracks(entry: impl AsRef<[u8]>) -> Bytes {
    el(Id::TRACKS, el(Id::TRACK_ENTRY, entry))
}

/// A file with the EBML header and one Segment.
pub(crate) fn file(segment: impl AsRef<[u8]>) -> Bytes {
    bytes![ebml(), el(Id::SEGMENT, segment)]
}

/// A file with one Cluster at time 1000, whose tracks are number 5 with 20 ms frames, and number 6
/// with none declared.
pub(crate) fn blocks(cluster: impl AsRef<[u8]>) -> Bytes {
    let laced = bytes![track(5), uint(Id::DEFAULT_DURATION, 20_000_000)];
    let entries = bytes![el(Id::TRACK_ENTRY, laced), el(Id::TRACK_ENTRY, track(6))];
    file(bytes![
        info(),
        el(Id::TRACKS, entries),
        el(Id::CLUSTER, bytes![uint(Id::TIMESTAMP, 1000), cluster]),
    ])
}

/// A block's contents: track number below 127, time, flags and frames.
pub(crate) fn block(number: u8, time: i16, flags: u8, frames: impl AsRef<[u8]>) -> Bytes {
    bytes![[0x80 | number], time.to_be_bytes(), [flags], frames]
}

pub(crate) fn simple(number: u8, time: i16, flags: u8, frames: impl AsRef<[u8]>) -> Bytes {
    el(Id::SIMPLE_BLOCK, block(number, time, flags, frames))
}
