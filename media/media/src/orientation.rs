//! Which side of an image is up.

use media_picture::Turn;

/// How an image is to be shown, compared with how it is stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Orientation {
    /// Whether left and right are swapped first.
    pub(crate) is_mirrored: bool,

    /// How far it is turned after that.
    pub(crate) turn: Turn,
}

/// The numbers in a TIFF block, with the byte order that it says it has.
struct Numbers<'a> {
    block: &'a [u8],
    is_little: bool,
}

impl Orientation {
    /// What cameras note as `Orientation` in Exif. `block` has the structure of a TIFF file, which may be cut off after
    /// that. `None` if it doesn't say, or nothing that means anything.
    ///
    /// This is section 2 of TIFF 6.0 for the structure, and page 36 for the meaning.
    pub(crate) fn of_exif(block: &[u8]) -> Option<Self> {
        /// Bytes of an entry in a directory.
        const ENTRY: usize = 12;

        /// The number of this field.
        const TAG: u16 = 274;

        let is_little = match block.first_chunk()? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        let numbers = Numbers { block, is_little };
        // It belongs to the first directory. The second is about a preview.
        let directory = usize::try_from(numbers.long(4)?).ok()?;
        let count = numbers.short(directory)?;
        let entries = directory.checked_add(2)?;
        let entries = (0..usize::from(count)).map_while(|index| entries.checked_add(index * ENTRY));
        let entry = entries
            .take_while(|&entry| entry < block.len())
            .find(|&entry| numbers.short(entry) == Some(TAG))?;
        let (kind, count) = (numbers.short(entry + 2)?, numbers.long(entry + 4)?);
        // It should be of the second kind, but readers are to take any of these for a whole number.
        let value = match kind {
            1 => numbers.bytes(entry + 8).map(|[byte]| byte.into()),
            3 => numbers.short(entry + 8).map(u32::from),
            4 => numbers.long(entry + 8),
            _ => None,
        };
        let (is_mirrored, turn) = match value.filter(|_| count == 1)? {
            1 => (false, Turn::None),
            2 => (true, Turn::None),
            3 => (false, Turn::Half),
            4 => (true, Turn::Half),
            5 => (true, Turn::ThreeQuarters),
            6 => (false, Turn::Quarter),
            7 => (true, Turn::Quarter),
            8 => (false, Turn::ThreeQuarters),
            _ => return None,
        };
        Some(Self { is_mirrored, turn })
    }
}

impl Numbers<'_> {
    fn bytes<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.block.get(at..)?.first_chunk().copied()
    }

    fn short(&self, at: usize) -> Option<u16> {
        let bytes = self.bytes(at)?;
        Some(if self.is_little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let bytes = self.bytes(at)?;
        Some(if self.is_little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }
}
