//! Bounded reassembly of ordered, non-interleaved H.264 data.

use alloc::vec::Vec;
use core::iter::FusedIterator;

use super::{H264, next_unit};
use crate::{Error, Header, Packet};

/// Recover complete NAL units from one ordered H.264 RTP stream.
/// Demultiplex sources, remove duplicates and reorder packets before
/// calling [`Self::push`]. This buffer only joins fragments within a NAL.
#[derive(Debug)]
//~ models rfc6184#7.1
pub struct H264Assembler {
    /// Session mapping for H.264 in packetization mode 1.
    payload_type: u8,

    /// Inclusive byte limit for one complete NAL unit.
    limit: usize,

    /// Header expected on the next FU-A, ignoring the RTP marker.
    expected: Option<Header>,

    /// Reconstructed NAL header and fragment bytes. Reused across units.
    bytes: Vec<u8>,
}

impl H264Assembler {
    /// Allocate nothing until a fragmented NAL arrives. The limit includes
    /// the NAL header and also applies to each member of an aggregate.
    #[must_use]
    pub const fn new(payload_type: u8, max_nal_bytes: usize) -> Self {
        Self {
            payload_type,
            limit: max_nal_bytes,
            expected: None,
            bytes: Vec::new(),
        }
    }

    /// Reset at end of stream or a known discontinuity. Returns whether
    /// this discarded an incomplete NAL unit.
    pub fn reset(&mut self) -> bool {
        self.bytes.clear();
        self.expected.take().is_some()
    }

    /// Accept the next ordered packet. A single NAL or STAP-A borrows
    /// directly from the packet. Fragments yield no units until the end,
    /// then one borrowed from this assembler. Check [`H264Units::interrupted`]
    /// before iterating to detect a new start that displaced a partial NAL.
    ///
    /// Preserve damage indications by combining the F bits of the fragments.
    /// The RTP marker never completes a fragmented NAL. Reserved NALs
    /// (0, 30 and 31) yield nothing and interrupt any pending fragments.
    ///
    /// # Errors
    /// An error from [`H264::read`], an unmatched continuation, exceeding the
    /// limit, or allocation failure discards any pending fragments. Nothing
    /// from the failing packet is returned, even for a multi-unit STAP-A.
    pub fn push<'a>(&'a mut self, packet: &Packet<'a>) -> Result<H264Units<'a>, Error> {
        let expected = self.expected.take();
        let mut result = H264Units {
            interrupted: expected.is_some(),
            single: None,
            members: &[],
        };
        let payload = match H264::read(packet, self.payload_type) {
            Err(Error::H264Type(0 | 30 | 31)) => return Ok(result),
            other => other?,
        };
        match payload {
            H264::Single(unit) => {
                self.check(unit.len())?;
                result.single = Some(unit);
            }
            H264::StapA(group) => {
                for unit in group.units() {
                    self.check(unit.len())?;
                }
                result.members = group.members;
            }
            H264::FuA {
                header,
                start,
                end,
                data,
            } => {
                let mut current = packet.header.marked(false);
                if start {
                    self.bytes.clear();
                    self.reserve(1 + data.len())?;
                    self.bytes.push(header);
                } else {
                    if expected != Some(current) {
                        return Err(Error::H264Continuation);
                    }
                    self.continue_nal(header, data.len())?;
                    result.interrupted = false;
                }
                self.bytes.extend_from_slice(data);
                if end {
                    result.single = Some(&self.bytes);
                } else {
                    current.sequence = current.sequence.wrapping_add(1);
                    self.expected = Some(current);
                }
            }
        }
        Ok(result)
    }

    fn continue_nal(&mut self, header: u8, extra: usize) -> Result<(), Error> {
        let first = self.bytes.first_mut().ok_or(Error::H264Continuation)?;

        // NRI and type must agree. Any fragment may signal damage.
        if *first & 0x7f != header & 0x7f {
            return Err(Error::H264Continuation);
        }
        *first |= header & 0x80;
        self.reserve(extra)
    }

    fn check(&self, length: usize) -> Result<(), Error> {
        if length > self.limit {
            return Err(Error::H264Limit(self.limit));
        }
        Ok(())
    }

    /// Amortize many tiny fragments without requesting more than the limit.
    fn reserve(&mut self, extra: usize) -> Result<(), Error> {
        let n = self.bytes.len().checked_add(extra).ok_or(Error::Capacity)?;
        self.check(n)?;
        let capacity = self.bytes.capacity();
        if n > capacity {
            let target = n.max(capacity.saturating_mul(2)).min(self.limit);
            self.bytes
                .try_reserve_exact(target - self.bytes.len())
                .map_err(|_| Error::Capacity)?;
        }
        Ok(())
    }
}

/// Complete H.264 NAL units from one packet, in decoding order.
#[derive(Debug)]
#[must_use = "iterate the complete NAL units and check interrupted() for loss"]
pub struct H264Units<'a> {
    /// A fresh start displaced unfinished fragments.
    interrupted: bool,

    /// An unfragmented NAL or the completed assembly.
    single: Option<&'a [u8]>,

    /// Unconsumed length-prefixed NAL units of a checked STAP-A.
    members: &'a [u8],
}

impl H264Units<'_> {
    /// Whether this packet started new data while a previous NAL was
    /// incomplete. The new packet is still consumed normally.
    #[must_use]
    pub const fn interrupted(&self) -> bool {
        self.interrupted
    }
}

impl<'a> Iterator for H264Units<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(unit) = self.single.take() {
            return Some(unit);
        }
        next_unit(&mut self.members)
    }
}

impl FusedIterator for H264Units<'_> {}
