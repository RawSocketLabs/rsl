//! A packet of one or more frames (section 5.26 and Annex B).

use core::iter::FusedIterator;

use crate::Error;

/// The one to eight coded frames in a packet, in decoding order. All borrow their bytes
/// from the packet. This reads the index alone, so the frames can still be malformed.
///
/// ```
/// use media_vp9::Frames;
///
/// // Two one-byte commands to show pictures already held in slots 0 and 1.
/// let packet = [0x88, 0x89, 0xc1, 1, 1, 0xc1];
/// let mut frames = Frames::new(&packet)?;
/// assert_eq!(frames.len(), 2);
/// assert_eq!(frames.next(), Some(&packet[..1]));
/// assert_eq!(frames.next(), Some(&packet[1..2]));
/// # Ok::<(), media_vp9::Error>(())
/// ```
#[derive(Clone, Debug)]
pub struct Frames<'a> {
    /// Frames in index order, followed by empty slots.
    parts: [&'a [u8]; 8],

    /// The interval still to return.
    remaining: core::ops::Range<usize>,
}

impl<'a> Frames<'a> {
    /// Splits a packet, validating the entire index before exposing any frames. Both
    /// markers must agree for an index to be present, even for a one-frame index.
    ///
    /// # Errors
    ///
    /// If the packet is empty or the lengths in an index do not cover it exactly
    /// with nonempty frames.
    pub fn new(packet: &'a [u8]) -> Result<Self, Error> {
        let &marker = packet.last().ok_or(Error::Short)?;
        let count = usize::from(marker & 7) + 1;
        let width = usize::from(marker >> 3 & 3) + 1;
        let length = 2 + count * width;
        let mut parts = [&[][..]; 8];
        if marker & 0xe0 != 0xc0 || packet.len() < length || packet[packet.len() - length] != marker
        {
            parts[0] = packet;
            return Ok(Self {
                parts,
                remaining: 0..1,
            });
        }

        let (mut data, index) = packet.split_at(packet.len() - length);
        for (to, size) in parts
            .iter_mut()
            .zip(index[1..length - 1].chunks_exact(width))
        {
            // Superframe sizes are little-endian, unlike the size before a tile.
            let mut bytes = [0; 4];
            bytes[..width].copy_from_slice(size);
            let size = usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| Error::Short)?;
            if size == 0 {
                return Err(Error::Value("frame size"));
            }
            (*to, data) = data.split_at_checked(size).ok_or(Error::Short)?;
        }
        if !data.is_empty() {
            return Err(Error::Extra);
        }
        Ok(Self {
            parts,
            remaining: 0..count,
        })
    }
}

impl<'a> Iterator for Frames<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        self.remaining.next().map(|index| self.parts[index])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.remaining.size_hint()
    }
}

impl DoubleEndedIterator for Frames<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.remaining.next_back().map(|index| self.parts[index])
    }
}

impl ExactSizeIterator for Frames<'_> {}
impl FusedIterator for Frames<'_> {}
