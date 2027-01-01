//! A single stack array per output packet. Put stuffing before elementary
//! bytes so a demuxer can never mistake padding for a NAL unit.

use bnb::{u2, u4, u13};

use super::{AvcAccessUnit, AvcMuxer};
use crate::{Header, Packet, PesHeader, Section};

type Bytes = [u8; Packet::SIZE];

/// Bytes available after a plain transport header.
const PAYLOAD: usize = Packet::SIZE - 4;

/// Length, flags and six PCR bytes in a picture's first packet.
const CLOCK: usize = 8;

fn packet(pid: u16, counter: u8, start: bool, control: u8) -> Bytes {
    let header = Header::new()
        .with_sync(0x47)
        .with_start(start)
        .with_pid(u13::new(pid))
        .with_control(u2::new(control))
        .with_counter(u4::new(counter));
    let mut bytes = [0xff; Packet::SIZE];
    bytes[..4].copy_from_slice(&header.to_be_bytes());
    bytes
}

/// A complete current section at pointer zero, padded to the end.
fn table(pid: u16, counter: u8, body: &[u8]) -> Bytes {
    let mut bytes = packet(pid, counter, true, 1);
    bytes[4] = 0;
    let end = 5 + body.len();
    bytes[5..end].copy_from_slice(body);
    bytes[end..end + 4].copy_from_slice(&Section::checksum(body).to_be_bytes());
    bytes
}

/// Transport 1, version zero, program 1.
//~ models itu-t-h222-0#2.4.4.4
pub(super) fn association(counter: u8) -> Bytes {
    let [hi, lo] = (0xe000 | AvcMuxer::MAP_PID).to_be_bytes();
    table(
        Packet::PAT,
        counter,
        &[0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, hi, lo],
    )
}

/// Version zero, one AVC stream with its own PCR. The video descriptor
/// allows still pictures and leaves frame packing unspecified. Use the leak
/// method, allow picture timing SEI, make no fixed-rate or POC assertion.
/// The timing descriptor is required even for some streams with explicit
/// PES timestamps, in particular when the SPS lacks VUI timing.
//~ models itu-t-h222-0#2.4.4.9
//~ models itu-t-h222-0#2.6.64
//~ models itu-t-h222-0#2.6.66
pub(super) fn map(counter: u8, [profile, flags, level]: [u8; 3]) -> Bytes {
    let [hi, lo] = (0xe000 | AvcMuxer::VIDEO_PID).to_be_bytes();
    table(
        AvcMuxer::MAP_PID,
        counter,
        &[
            2, 0xb0, 28, 0, 1, 0xc1, 0, 0, hi, lo, 0xf0, 0, 0x1b, hi, lo, 0xf0, 10, 0x28, 4,
            profile, flags, level, 0xbf, 0x2a, 2, 0x7e, 0x3f,
        ],
    )
}

/// 33-bit base, six reserved bits and zero extension.
//~ models itu-t-h222-0#2.4.3.5
fn pcr(packet: &mut Bytes, at: u64) {
    let raw = ((at % PesHeader::PERIOD) << 15) | 0x7e00;
    packet[6..12].copy_from_slice(&raw.to_be_bytes()[2..]);
}

/// Adaptation only, repeating the most recent counter.
pub(super) fn clock(counter: u8, at: u64) -> Bytes {
    let mut bytes = packet(AvcMuxer::VIDEO_PID, counter, false, 2);
    bytes[4] = 183;
    bytes[5] = 0x10;
    pcr(&mut bytes, at);
    bytes
}

/// Each group of 3, 15 and 15 timestamp bits ends in a marker bit.
//~ models itu-t-h222-0#2.4.3.7
fn timestamp(out: &mut [u8], prefix: u64, ticks: u64) {
    let value = (prefix << 36)
        | (((ticks >> 30) & 7) << 33)
        | (((ticks >> 15) & 0x7fff) << 17)
        | ((ticks & 0x7fff) << 1)
        | 0x0001_0001_0001;
    out.copy_from_slice(&value.to_be_bytes()[3..]);
}

impl AvcAccessUnit<'_> {
    fn header_size(&self) -> usize {
        if self.pts == self.dts { 14 } else { 19 }
    }

    /// One aligned access unit. Signal the exact length whenever it fits.
    //~ models itu-t-h222-0#2.4.3.6
    fn header(&self, header: &mut [u8]) {
        let length = u16::try_from(header.len() - 6 + self.bytes.len()).unwrap_or(0);
        let [hi, lo] = length.to_be_bytes();
        header[..7].copy_from_slice(&[0, 0, 1, 0xe0, hi, lo, 0x84]);
        if self.pts == self.dts {
            header[7..9].copy_from_slice(&[0x80, 5]);
            timestamp(&mut header[9..14], 2, self.pts);
        } else {
            header[7..9].copy_from_slice(&[0xc0, 10]);
            timestamp(&mut header[9..14], 3, self.pts);
            timestamp(&mut header[14..19], 1, self.dts);
        }
    }
}

pub(super) fn count(unit: &AvcAccessUnit<'_>, start: bool) -> usize {
    if start {
        let first = PAYLOAD - CLOCK - unit.header_size();
        1 + unit.bytes.len().saturating_sub(first).div_ceil(PAYLOAD)
    } else {
        unit.bytes.len().div_ceil(PAYLOAD)
    }
}

pub(super) fn video(unit: &mut AvcAccessUnit<'_>, counter: u8, start: bool) -> Bytes {
    let header = if start { unit.header_size() } else { 0 };
    let room = PAYLOAD - header - if start { CLOCK } else { 0 };
    let take = unit.bytes.len().min(room);
    let extra = PAYLOAD - header - take;
    let mut bytes = packet(
        AvcMuxer::VIDEO_PID,
        counter,
        start,
        if extra == 0 { 1 } else { 3 },
    );
    if extra != 0 {
        bytes[4] = u8::try_from(extra - 1).expect("adaptation field fits in a packet");
        if extra > 1 {
            bytes[5] = 0;
        }
    }
    if start {
        bytes[5] = if unit.random_access { 0x50 } else { 0x10 };
        pcr(&mut bytes, unit.dts - AvcMuxer::LEAD);
        unit.header(&mut bytes[4 + extra..4 + extra + header]);
    }
    let (payload, rest) = unit.bytes.split_at(take);
    bytes[Packet::SIZE - take..].copy_from_slice(payload);
    unit.bytes = rest;
    bytes
}
