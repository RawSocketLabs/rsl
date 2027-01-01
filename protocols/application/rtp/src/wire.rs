//! Network-order headers and the slices they delimit.

use alloc::vec::Vec;
use core::mem;

use bnb::{BitEncode, BitWriter, bin, bitfield, u2, u4, u7};

use crate::{Error, Extension, Header, Packet, Sources};

/// Control word for a profile with one marker bit.
#[bitfield(u16, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Flags {
    /// Protocol version.
    version: u2,

    /// Whether a trailing count delimits padding.
    padding: bool,

    /// Whether an extension follows the source list.
    extension: bool,

    /// Number of contributing sources.
    count: u4,

    /// Event defined by the payload format.
    marker: bool,

    /// Number in the session's payload map.
    payload_type: u7,
}

/// The twelve octets common to all RTP data packets.
#[bin(big, no_builder)]
struct Fixed {
    /// Presence bits, source count, marker and payload type.
    flags: Flags,

    /// Packet order in the source's sequence space.
    sequence: u16,

    /// Instant in the payload clock.
    timestamp: u32,

    /// Synchronization source.
    ssrc: u32,
}

/// The word preceding the extension's data.
#[bin(big, no_builder)]
struct Prefix {
    /// Profile-defined extension identifier.
    profile: u16,

    /// Number of following 32-bit words.
    words: u16,
}

const FIXED: usize = 12;
const WORD: usize = 4;

//~ models rfc3550#5.1
pub(super) fn decode(bytes: &[u8]) -> Result<Packet<'_>, Error> {
    let (head, rest) = bytes.split_at_checked(FIXED).ok_or(Error::Header)?;
    let fixed = Fixed::decode_exact(head).map_err(|_| Error::Header)?;
    let flags = fixed.flags;
    let count = usize::from(flags.count().value());
    let (ids, mut data) = rest.split_at_checked(count * WORD).ok_or(Error::Sources)?;
    let extension = if flags.extension() {
        let (prefix, body) = data.split_at_checked(WORD).ok_or(Error::Extension)?;
        let prefix = Prefix::decode_exact(prefix).map_err(|_| Error::Extension)?;
        let len = usize::from(prefix.words)
            .checked_mul(WORD)
            .ok_or(Error::Extension)?;
        let (words, rest) = body.split_at_checked(len).ok_or(Error::Extension)?;
        data = rest;
        Some(Extension {
            profile: prefix.profile,
            data: words,
        })
    } else {
        None
    };
    let pad = if flags.padding() {
        let count = data
            .last()
            .copied()
            .filter(|&n| n != 0)
            .ok_or(Error::Padding)?;
        usize::from(count)
    } else {
        0
    };
    let (payload, padding) = data.split_at(data.len().checked_sub(pad).ok_or(Error::Padding)?);
    Ok(Packet {
        header: Header {
            version: flags.version().value(),
            marker: flags.marker(),
            payload_type: flags.payload_type().value(),
            sequence: fixed.sequence,
            timestamp: fixed.timestamp,
            ssrc: fixed.ssrc,
        },
        sources: Sources::Wire(ids),
        extension,
        payload,
        padding,
    })
}

/// Convert field widths before touching the caller's allocation.
fn headers(packet: &Packet<'_>) -> Result<(Fixed, Option<Prefix>), Error> {
    let header = packet.header;
    let version = u2::try_new(header.version).map_err(|_| Error::Version(header.version))?;
    let kind =
        u7::try_new(header.payload_type).map_err(|_| Error::PayloadType(header.payload_type))?;
    let count = packet.sources.len();
    if count > 15 {
        return Err(Error::SourceCount(count));
    }
    if let Some(&byte) = packet.padding.last() {
        if usize::from(byte) != packet.padding.len() {
            return Err(Error::Padding);
        }
    }
    let extension = if let Some(extra) = packet.extension {
        let n = extra.data.len();
        if n % WORD != 0 {
            return Err(Error::ExtensionSize(n));
        }
        let words = u16::try_from(n / WORD).map_err(|_| Error::ExtensionSize(n))?;
        Some(Prefix {
            profile: extra.profile,
            words,
        })
    } else {
        None
    };
    let flags = Flags::new()
        .with_version(version)
        .with_padding(!packet.padding.is_empty())
        .with_extension(extension.is_some())
        .with_count(u4::new(u8::try_from(count).expect("at most fifteen")))
        .with_marker(header.marker)
        .with_payload_type(kind);
    let fixed = Fixed {
        flags,
        sequence: header.sequence,
        timestamp: header.timestamp,
        ssrc: header.ssrc,
    };
    Ok((fixed, extension))
}

fn length(packet: &Packet<'_>) -> Result<usize, Error> {
    let extension = packet.extension.map_or(0, |e| WORD + e.data.len());
    (FIXED + WORD * packet.sources.len())
        .checked_add(extension)
        .and_then(|n| n.checked_add(packet.payload.len()))
        .and_then(|n| n.checked_add(packet.padding.len()))
        .ok_or(Error::Capacity)
}

pub(super) fn size(packet: &Packet<'_>) -> Result<usize, Error> {
    headers(packet)?;
    length(packet)
}

pub(super) fn write(packet: &Packet<'_>, out: &mut Vec<u8>) -> Result<(), Error> {
    let (fixed, extension) = headers(packet)?;
    let n = length(packet)?;
    out.try_reserve(n.saturating_sub(out.len()))
        .map_err(|_| Error::Capacity)?;
    out.clear();
    let mut writer = BitWriter::from_bytes(mem::take(out), <Fixed as BitEncode>::LAYOUT)
        .expect("the buffer is empty");
    fixed.bit_encode(&mut writer).expect("fixed header fits");
    for id in packet.csrcs() {
        writer.write(id).expect("fifteen sources fit");
    }
    if let Some(prefix) = extension {
        prefix
            .bit_encode(&mut writer)
            .expect("extension header fits");
    }
    *out = writer.into_bytes();
    if let Some(extra) = packet.extension {
        out.extend_from_slice(extra.data);
    }
    out.extend_from_slice(packet.payload);
    out.extend_from_slice(packet.padding);
    debug_assert_eq!(out.len(), n);
    Ok(())
}
