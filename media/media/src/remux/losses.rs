//! What of an MP4 file a new Matroska file does not have, by name.

use std::borrow::Cow;
use std::ops::Range;

use media_isobmff::{Atom, Code};

use crate::note::Notes;
use crate::{Kind, Mp4};

/// Goes through what is in `moov` besides the tracks themselves.
pub(super) struct Losses<'a> {
    /// The bytes of `moov`.
    moov: &'a [u8],

    /// Its offset in the file.
    at: u64,

    pub(super) notes: Notes,
}

/// An atom, by where it is in some bytes.
struct Child {
    code: Code,
    at: usize,
    body: Range<usize>,
}

/// What some tags are in, which says how each is named.
#[derive(Clone, Copy, PartialEq)]
enum Holder {
    UserData,
    Meta,
    List,
}

impl<'a> Losses<'a> {
    pub(super) fn new(stored: &Mp4, moov: &'a [u8]) -> Self {
        Self {
            moov,
            at: stored.movie.atom.at,
            notes: Notes::default(),
        }
    }

    /// Notes what `moov` has for the whole file. `is_gapless` says whether the new file has sound start and end
    /// where the source does.
    pub(super) fn movie(&mut self, stored: &Mp4, is_gapless: bool) {
        let body = stored.movie.atom.body.start - self.at;
        let body = usize::try_from(body).unwrap_or(usize::MAX)..self.moov.len();
        for child in Self::children(self.moov, body) {
            match &child.code.0 {
                b"mvhd" => {
                    // Its version says how long the dates are.
                    let bytes = self.moov.get(child.body).unwrap_or_default();
                    let date = match bytes.first() {
                        Some(0) => bytes.get(4..8),
                        _ => bytes.get(4..12),
                    };
                    if date.is_some_and(|date| date.iter().any(|&byte| byte != 0)) {
                        self.name("creation date", child.at);
                    }
                }
                b"udta" => self.tags(Holder::UserData, child.body, is_gapless),
                b"meta" => self.tags(Holder::Meta, child.body, is_gapless),
                b"trak" | b"mvex" | b"iods" | b"free" | b"skip" | b"wide" => {}
                _ => self.name(child.code.to_string(), child.at),
            }
        }
    }

    /// Notes an atom of a track that nothing was made of.
    pub(super) fn atom(&mut self, atom: &Atom, kind: Kind) {
        let within = |at: u64| usize::try_from(at.checked_sub(self.at)?).ok();
        let body = || Some(within(atom.body.start)?..within(atom.body.end)?);
        match &atom.code.0 {
            // These only say again what the frames do, or help to find them.
            b"vmhd" | b"smhd" | b"nmhd" | b"gmhd" | b"cslg" | b"sdtp" | b"load" | b"free"
            | b"skip" | b"wide" | b"btrt" => {}
            b"udta" | b"meta" if body().is_some_and(|body| body.end <= self.moov.len()) => {
                let holder = if atom.code.0 == *b"udta" {
                    Holder::UserData
                } else {
                    Holder::Meta
                };
                self.tags(holder, body().unwrap_or_default(), true);
            }
            // This one says how the file is read, not what the track is.
            b"hdlr"
                if self
                    .moov
                    .get(body().unwrap_or_default())
                    .and_then(|body| body.get(4..8))
                    == Some(b"dhlr") => {}
            // Pictures are not interlaced unless a file says so.
            b"fiel"
                if self
                    .moov
                    .get(body().unwrap_or_default())
                    .is_some_and(|body| body.first() == Some(&1)) => {}
            // How long before a sound to start is what Matroska says of the whole track, or knows by the codec.
            b"sgpd" | b"sbgp" if kind == Kind::Audio && self.is_roll(body()) => {}
            _ => {
                self.notes.not_read(atom.code.to_string(), atom.at);
            }
        }
    }

    /// Whether the samples of a group only have that in common.
    fn is_roll(&self, body: Option<Range<usize>>) -> bool {
        let body = body.and_then(|body| self.moov.get(body));
        let kind = body.and_then(|body| body.get(4..8));
        kind.is_some_and(|kind| kind == b"roll" || kind == b"prol")
    }

    fn name(&mut self, name: impl Into<String>, at: usize) {
        self.notes.not_read(name.into(), self.at + at as u64);
    }

    /// Notes each tag in `body`. What iTunes says of where sound starts and ends is none if `is_gapless`.
    fn tags(&mut self, holder: Holder, body: Range<usize>, is_gapless: bool) {
        let mut todo = vec![(holder, body)];
        let mut keys = Vec::new();
        while let Some((holder, mut body)) = todo.pop() {
            // In MP4 it starts with a version, but not in QuickTime.
            if holder == Holder::Meta
                && self
                    .moov
                    .get(body.clone())
                    .is_some_and(|body| body.starts_with(&[0; 4]))
            {
                body.start += 4;
            }
            for child in Self::children(self.moov, body) {
                let bytes = self.moov.get(child.body.clone()).unwrap_or_default();
                match (holder, &child.code.0) {
                    (Holder::UserData, b"meta") => todo.push((Holder::Meta, child.body)),
                    (Holder::Meta, b"ilst") => todo.push((Holder::List, child.body)),
                    (Holder::Meta, b"keys") => keys = Self::keys(bytes),
                    // What wrote the source did not write the new file.
                    (Holder::Meta, b"hdlr")
                    | (_, b"free" | b"skip" | b"\xA9too" | b"\xA9swr" | b"\xA9enc") => {}
                    (Holder::List, b"----") => {
                        let mut parts = Self::children(self.moov, child.body);
                        let name = parts.find(|part| part.code.0 == *b"name");
                        let name = name.and_then(|name| self.moov.get(name.body)?.get(4..));
                        let name = name.map_or("----".into(), Self::text);
                        if !is_gapless || name != "iTunSMPB" {
                            self.name(name, child.at);
                        }
                    }
                    (Holder::List, &code) => {
                        let place = usize::try_from(u32::from_be_bytes(code)).unwrap_or(0);
                        let key = place.checked_sub(1).and_then(|place| keys.get(place));
                        let name = key.cloned().unwrap_or_else(|| Self::tag(child.code));
                        self.name(name, child.at);
                    }
                    _ => self.name(Self::tag(child.code), child.at),
                }
            }
        }
    }

    /// The name of a tag, such as `©nam` for the title. In Mac Roman and in Latin-1, 0xA9 is that sign.
    fn tag(code: Code) -> String {
        code.to_string().replace("\\xa9", "©")
    }

    /// Names that a list goes by, after four bytes of version and four of how many there are.
    fn keys(bytes: &[u8]) -> Vec<String> {
        let keys = Self::children(bytes, 8..bytes.len());
        let keys = keys.map(|key| bytes.get(key.body).unwrap_or_default());
        keys.map(|key| Self::text(key).into_owned()).collect()
    }

    /// As much of a name as anyone needs to know it by. Many tags can have the same one.
    fn text(name: &[u8]) -> Cow<'_, str> {
        const LONGEST: usize = 200;
        String::from_utf8_lossy(&name[..name.len().min(LONGEST)])
    }

    /// The atoms in this part of some bytes. It ends with the first that does not fit.
    fn children(bytes: &[u8], range: Range<usize>) -> impl Iterator<Item = Child> + use<'_> {
        let mut at = range.start;
        std::iter::from_fn(move || {
            let rest = bytes.get(at..range.end)?;
            let (&[a, b, c, d, ref code @ ..], _) = rest.split_first_chunk::<8>()?;
            let (head, size) = match u32::from_be_bytes([a, b, c, d]) {
                1 => (16, u64::from_be_bytes(*rest.get(8..)?.first_chunk()?)),
                size => (8, size.into()),
            };
            let size = usize::try_from(size).ok()?;
            if size < head || size > rest.len() {
                return None;
            }
            let child = Child {
                code: Code(code.first_chunk().copied()?),
                at,
                body: at + head..at + size,
            };
            at += size;
            Some(child)
        })
    }
}
