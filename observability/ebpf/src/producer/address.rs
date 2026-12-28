//! IP addresses as the helpers take them, in network byte order.

use core::net::{Ipv4Addr, Ipv6Addr};

mod sealed {
    pub trait Sealed {}
}

/// An [`Ipv4Addr`] or an [`Ipv6Addr`].
pub trait Address: Copy + sealed::Sealed {
    /// The address in memory, as 32-bit words.
    #[doc(hidden)]
    type Words: Copy;

    #[doc(hidden)]
    fn words(self) -> Self::Words;

    /// `AF_INET` or `AF_INET6`.
    #[doc(hidden)]
    fn family(self) -> u8;

    /// Store the words at the start of a longer field.
    #[doc(hidden)]
    fn put(self, field: &mut [u32]);
}

impl sealed::Sealed for Ipv4Addr {}
impl Address for Ipv4Addr {
    type Words = [u32; 1];

    #[inline(always)]
    fn words(self) -> [u32; 1] {
        [self.to_bits().to_be()]
    }

    #[inline(always)]
    fn family(self) -> u8 {
        2
    }

    #[inline(always)]
    fn put(self, field: &mut [u32]) {
        field[0] = self.to_bits().to_be();
    }
}

impl sealed::Sealed for Ipv6Addr {}
impl Address for Ipv6Addr {
    type Words = [u32; 4];

    #[inline(always)]
    fn words(self) -> [u32; 4] {
        words(&self.octets())
    }

    #[inline(always)]
    fn family(self) -> u8 {
        10
    }

    #[inline(always)]
    fn put(self, field: &mut [u32]) {
        field[..4].copy_from_slice(&self.words());
    }
}

/// Sixteen bytes in memory as four words. Fewer bytes leave zeros.
#[inline(always)]
pub(super) fn words(bytes: &[u8]) -> [u32; 4] {
    let mut words = [0; 4];
    for (word, bytes) in words.iter_mut().zip(bytes.chunks_exact(4)) {
        *word = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    words
}
