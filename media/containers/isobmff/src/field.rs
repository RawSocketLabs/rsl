//! Atoms that are in memory, and what is found inside them.

use alloc::vec::Vec;
use core::cmp;
use core::mem;
use core::num::NonZeroU32;

use bnb::BitError;
use media_types::Clock;

use crate::code::{Atom, Head, Unread};
use crate::preface::Kept;
use crate::{Code, Error, ErrorKind, WriteError};

/// Reads a layout from the start of some bytes. Also gives how many it takes.
type Decode<T> = fn(&[u8]) -> Result<(T, usize), BitError>;

/// An atom with its contents.
#[derive(Clone)]
pub(crate) struct Field<'a> {
    pub(crate) atom: Atom,
    pub(crate) bytes: &'a [u8],
}

impl<'a> Field<'a> {
    /// The atom that was read as `atom`, given all its bytes again.
    pub(crate) fn given(atom: &Atom, bytes: &'a [u8]) -> Result<Self, WriteError> {
        let not_this = WriteError::NotThis(atom.code);
        let head = Head::read(bytes).ok().filter(|head| head.code == atom.code);
        let head = head.ok_or(not_this.clone())?;
        let width = u64::from(head.width);
        let same = atom.at.checked_add(width) == Some(atom.body.start)
            && atom.body.end.checked_sub(atom.at) == Some(bytes.len() as u64);
        let body = bytes.get(usize::from(head.width)..).filter(|_| same);
        Ok(Self {
            atom: atom.clone(),
            bytes: body.ok_or(not_this)?,
        })
    }

    /// The atom that was read as `atom` and is somewhere inside this one.
    pub(crate) fn part(&self, atom: &Atom) -> Result<Self, WriteError> {
        let place = |at: u64| usize::try_from(at.checked_sub(self.atom.body.start)?).ok();
        let range = place(atom.at).zip(place(atom.body.end));
        let bytes = range.and_then(|(from, to)| self.bytes.get(from..to));
        Self::given(atom, bytes.ok_or(WriteError::NotThis(atom.code))?)
    }

    /// The atoms inside it: the first of each of `wanted`, and all those that are none of these.
    pub(crate) fn split<const N: usize>(
        &self,
        wanted: [Code; N],
    ) -> Result<([Option<Self>; N], Vec<Kept>), Error> {
        let mut found = [const { None }; N];
        let mut kept = Vec::new();
        for child in self.children() {
            let child = child?;
            match wanted.iter().position(|&code| code == child.code()) {
                Some(place) => {
                    found[place].get_or_insert(child);
                }
                None => kept.push(Kept {
                    atom: child.atom,
                    body: child.bytes.to_vec(),
                }),
            }
        }
        Ok((found, kept))
    }

    pub(crate) const fn code(&self) -> Code {
        self.atom.code
    }

    /// The error for contents that are too short, or that say what they may not.
    pub(crate) const fn bad(&self) -> Error {
        self.atom.error(ErrorKind::BadValue(self.atom.code))
    }

    /// The same atom without the first `skip` bytes of its contents.
    pub(crate) fn after(&self, skip: usize) -> Result<Self, Error> {
        let mut rest = self.clone();
        rest.bytes = self.bytes.get(skip..).ok_or(self.bad())?;
        rest.atom.body.start += skip as u64;
        Ok(rest)
    }

    /// The atoms inside it.
    pub(crate) const fn children(&self) -> Children<'a> {
        Children {
            bytes: self.bytes,
            at: self.atom.body.start,
            parent: self.atom.code,
        }
    }

    /// The atoms inside it after the first `skip` bytes.
    pub(crate) fn children_after(&self, skip: usize) -> Result<Children<'a>, Error> {
        self.after(skip).map(|rest| rest.children())
    }

    /// The fixed layout its contents start with, such as `TrackHeader::decode_prefix` reads. Bytes
    /// after that are left alone, as newer versions of an atom may add some.
    pub(crate) fn layout<T>(&self, decode: Decode<T>) -> Result<T, Error> {
        decode(self.bytes)
            .map(|(value, _)| value)
            .map_err(|_| self.bad())
    }

    /// Encryption metadata can be present even if an entry claims to
    /// contain plain samples. Keep unrelated groups such as audio roll.
    pub(crate) fn signals_encryption(&self) -> bool {
        match self.code() {
            Code::SENC => true,
            // PIFF 1.1 §5.3.2 names this Sample Encryption Box by its user type.
            Code::UUID => self
                .bytes
                .starts_with(b"\xa2\x39\x4f\x52\x5a\x9b\x4f\x14\xa2\x44\x6c\x42\x7c\x64\x8d\xf4"),
            Code::SGPD | Code::SBGP => self.bytes.get(4..8) == Some(b"seig"),
            _ => false,
        }
    }

    /// The version that most atoms' contents start with.
    pub(crate) fn version(&self) -> Result<u8, Error> {
        self.bytes.first().copied().ok_or(self.bad())
    }

    /// The clock that ticks `rate` times a second, which this atom gives.
    pub(crate) fn clock(&self, rate: u32) -> Result<Clock, Error> {
        NonZeroU32::new(rate).map(Clock::from).ok_or(self.bad())
    }

    /// Rows of `N` bytes each, after a count that is `before` bytes in.
    pub(crate) fn table<const N: usize>(&self, before: usize) -> Result<Table<'a, N>, Error> {
        let counted = self.bytes.get(before..).and_then(<[u8]>::split_first_chunk);
        let (claimed, rest) = counted.ok_or(self.bad())?;
        let claimed = u32::from_be_bytes(*claimed);
        let rows = rest.as_chunks().0;
        Ok(Table {
            claimed,
            rows: &rows[..cmp::min(rows.len(), claimed as usize)],
            at: self.atom.body.start + before as u64 + 4,
        })
    }
}

/// The rows of a table that are there.
pub(crate) struct Table<'a, const N: usize> {
    /// How many it says it has.
    claimed: u32,

    pub(crate) rows: &'a [[u8; N]],

    /// Offset of the first.
    at: u64,
}

impl<const N: usize> Table<'_, N> {
    /// Whether some of the rows it claims are not there.
    pub(crate) const fn is_cut(&self) -> bool {
        self.rows.len() < self.claimed as usize
    }

    /// Offset of row `index`.
    pub(crate) const fn row_at(&self, index: usize) -> u64 {
        self.at + (index * N) as u64
    }
}

/// Splits a row into 32-bit numbers.
pub(crate) fn words<const N: usize>(row: &[u8]) -> [u32; N] {
    let mut words = [0; N];
    for (word, bytes) in words.iter_mut().zip(row.as_chunks().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    words
}

/// The atoms of a parent that is in memory, in order. It ends after the first error.
pub(crate) struct Children<'a> {
    bytes: &'a [u8],
    at: u64,
    parent: Code,
}

impl<'a> Children<'a> {
    fn advance(&mut self) -> Result<Field<'a>, Error> {
        let bad = Error::new(self.at, ErrorKind::BadAtom);
        let head = match Head::read(self.bytes) {
            Ok(head) => head,
            Err(Unread::Short(_) | Unread::Bad) => return Err(bad),
        };
        let atom = head.place(self.at, Some(self.parent))?;
        let atom = atom.ok_or(Error::new(self.at, ErrorKind::OpenSize(head.code)))?;
        let length = usize::try_from(atom.body.end - self.at).ok();
        let split = length.and_then(|length| self.bytes.split_at_checked(length));
        let (whole, rest) = split.ok_or_else(|| atom.error(ErrorKind::Overrun(atom.code)))?;
        self.bytes = rest;
        self.at = atom.body.end;
        Ok(Field {
            atom,
            bytes: &whole[usize::from(head.width)..],
        })
    }
}

impl<'a> Iterator for Children<'a> {
    type Item = Result<Field<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        // QuickTime ends some lists of atoms with four zero bytes.
        let ended = self.bytes.len() < 8 && self.bytes.iter().all(|&byte| byte == 0);
        if ended {
            return None;
        }
        let child = self.advance();
        if child.is_err() {
            self.bytes = &[];
        }
        Some(child)
    }
}

/// What reading an atom turned up besides its values.
pub(crate) struct Notes {
    /// Atoms that this crate does not interpret.
    other: Vec<Atom>,

    /// Faults that spoil one value and nothing else.
    faults: Vec<Error>,

    /// How many more of either may be kept, or of what else counts towards the limit.
    room: usize,
}

impl Notes {
    /// Most atoms and faults kept from one atom, since each may take only a few bytes of it.
    pub(crate) const MAX: usize = 1 << 16;

    pub(crate) const fn new() -> Self {
        Self {
            other: Vec::new(),
            faults: Vec::new(),
            room: Self::MAX,
        }
    }

    /// Keeps an atom that this crate does not interpret.
    pub(crate) fn other(&mut self, atom: Atom) {
        if self.has_room() {
            self.other.push(atom);
        }
    }

    /// Adds to a list that is kept elsewhere but counts towards the same limit.
    pub(crate) fn list<T>(&mut self, list: &mut Vec<T>, item: T) {
        if self.has_room() {
            list.push(item);
        }
    }

    /// Uses up `count` places for a list that is kept elsewhere, or none if there are too few.
    pub(crate) const fn reserve(&mut self, count: usize) -> bool {
        let fits = count < self.room;
        if fits {
            self.room -= count;
        }
        fits
    }

    /// Uses up a place, if there is one left.
    pub(crate) const fn has_room(&mut self) -> bool {
        let left = self.room.checked_sub(1);
        if let Some(left) = left {
            self.room = left;
        }
        left.is_some()
    }

    /// Keeps a fault that spoils one value and nothing else.
    pub(crate) fn fault(&mut self, fault: Error) {
        if self.has_room() {
            self.faults.push(fault);
        }
    }

    /// How many places are used up.
    pub(crate) const fn used(&self) -> usize {
        Self::MAX - self.room
    }

    /// Whether some may have been lost. The caller must then give up on `atom`.
    pub(crate) fn overflow(&self, atom: &Atom) -> Result<(), Error> {
        if self.room == 0 {
            return Err(atom.error(ErrorKind::TooLarge(atom.code)));
        }
        Ok(())
    }

    pub(crate) fn take_other(&mut self) -> Vec<Atom> {
        mem::take(&mut self.other)
    }

    pub(crate) fn take_faults(&mut self) -> Vec<Error> {
        mem::take(&mut self.faults)
    }

    /// Keeps the fault if there was one, so that reading goes on without the value.
    pub(crate) fn checked<T>(&mut self, read: Result<T, Error>) -> Option<T> {
        read.map_err(|fault| self.fault(fault)).ok()
    }
}
