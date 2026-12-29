//! Takes a file apart into what its markers say (section B.1.1).

use super::Error;

/// The next marker of a file, and what belongs to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Segment<'a> {
    /// The second byte of the marker.
    pub(super) kind: u8,

    /// What follows its length. Empty if it has none.
    pub(super) data: &'a [u8],

    /// Whether it comes right after the one before, as it should.
    pub(super) is_plain: bool,
}

/// Starts every image.
const START: u8 = 0xD8;

/// Ends it.
pub(super) const END: u8 = 0xD9;

/// Comes after a part of the data that can be decoded on its own. There are eight of them, which take turns.
pub(super) const RESTART: u8 = 0xD0;

/// The last of those.
pub(super) const LAST_RESTART: u8 = 0xD7;

/// The next marker in `data`, whatever comes before it: its second byte, how many bytes come before its first one, and
/// what follows it. Before it there may be more bytes of 0xFF, which count as part of it.
pub(super) fn find_marker(data: &[u8]) -> Option<(u8, usize, &[u8])> {
    let mut rest = data;
    loop {
        let start = rest.iter().position(|&byte| byte == 0xFF)?;
        let after = &rest[start..];
        let size = after.iter().position(|&byte| byte != 0xFF)?;
        rest = &after[size + 1..];
        if after[size] != 0 {
            let before = data.len() - rest.len() - size - 1;
            return Some((after[size], before, rest));
        }
    }
}

impl<'a> Segment<'a> {
    /// Whether it says how large an image is, and how it is coded.
    pub(super) const fn is_header(&self) -> bool {
        matches!(self.kind, 0xC0..=0xC3 | 0xC5..=0xCF | 0xDE | 0xDF)
    }

    /// What follows the first marker of a file.
    pub(super) fn start(file: &'a [u8]) -> Result<&'a [u8], Error> {
        match file {
            [0xFF, START, rest @ ..] => Ok(rest),
            [] | [0xFF] => Err(Error::Short),
            _ => Err(Error::NoStart),
        }
    }

    /// The next one, which is taken away from `rest`. There is none after the last, or if the data just ends.
    pub(super) fn next(rest: &mut &'a [u8]) -> Result<Option<Self>, Error> {
        let mut is_first = true;
        while let Some((kind, before, after)) = find_marker(rest) {
            let is_plain = is_first && before == 0;
            is_first = false;
            match kind {
                START | END => return Ok(None),
                // These have no length, and don't belong here.
                0x01 | RESTART..=LAST_RESTART => {
                    *rest = after;
                    continue;
                }
                _ => {}
            }
            let (&length, after) = after.split_first_chunk::<2>().ok_or(Error::Short)?;
            let length = usize::from(u16::from_be_bytes(length));
            let size = length.checked_sub(2).ok_or(Error::Value("length"))?;
            let (data, after) = after.split_at_checked(size).ok_or(Error::Short)?;
            *rest = after;
            return Ok(Some(Self {
                kind,
                data,
                is_plain,
            }));
        }
        *rest = &[];
        Ok(None)
    }
}

/// What follows a segment, of which `data` starts with the length.
fn skipped(data: &[u8]) -> Option<&[u8]> {
    let length = u16::from_be_bytes(*data.first_chunk()?);
    data.get(length.max(2).into()..)
}

/// Where an image ends if all that it has to say comes before `rest`: how many bytes of that still belong to it. If no
/// marker ends it, that is where another one starts, or all of it.
pub(super) fn end(rest: &[u8]) -> usize {
    let mut after = rest;
    while let Some((kind, before, next)) = find_marker(after) {
        match kind {
            START => return rest.len() - after.len() + before,
            END => return rest.len() - next.len(),
            0x01 | RESTART..=LAST_RESTART => after = next,
            // What is in a segment is not looked at, unless its length is wrong.
            _ => after = skipped(next).unwrap_or(next),
        }
    }
    rest.len()
}
