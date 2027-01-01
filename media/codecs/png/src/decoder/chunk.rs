//! Takes a file apart into its chunks: section 5.3.

use super::Error;
use crate::chunk::checksum;

/// A chunk of a file, or as much of it as there is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Chunk<'a> {
    /// Its type.
    pub(super) kind: [u8; 4],

    /// Its data.
    pub(super) data: &'a [u8],

    /// Both together, which the checksum is of.
    checked: &'a [u8],

    /// The checksum. There is none if the file ends before it does.
    sum: Option<[u8; 4]>,
}

impl<'a> Chunk<'a> {
    /// The next one, which is taken away from `rest`. There is none if that ends before the data starts.
    pub(super) fn next(rest: &mut &'a [u8]) -> Result<Option<Self>, Error> {
        let Some((&length, after)) = rest.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let Some((&kind, following)) = after.split_first_chunk::<4>() else {
            return Ok(None);
        };
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return Err(Error::Value("type of a chunk"));
        }
        // It is less than 2 GiB: section 7.1.
        let length = usize::try_from(i32::from_be_bytes(length));
        let length = length.map_err(|_| Error::Value("length of a chunk"))?;
        let size = kind.len() + length.min(following.len());
        let (checked, after) = after.split_at(size);
        let sum = after.split_first_chunk::<4>();
        *rest = sum.map_or(&[], |(_, after)| after);
        Ok(Some(Self {
            kind,
            data: &checked[kind.len()..],
            checked,
            sum: sum.map(|(&sum, _)| sum),
        }))
    }

    /// The whole data of one that the image can't be decoded without.
    pub(super) fn needed(&self) -> Result<&'a [u8], Error> {
        if self.sum.is_none() {
            Err(Error::Short)
        } else if self.is_wrong() {
            Err(Error::Checksum(self.kind))
        } else {
            Ok(self.data)
        }
    }

    /// Whether it has another checksum than it says.
    pub(super) fn is_wrong(&self) -> bool {
        let sum = self.sum.map(u32::from_be_bytes);
        sum.is_some_and(|sum| sum != checksum(self.checked))
    }

    /// Whether the image can't be decoded by who doesn't know this type: section 5.4.
    pub(super) const fn is_critical(&self) -> bool {
        self.kind[0].is_ascii_uppercase()
    }
}
