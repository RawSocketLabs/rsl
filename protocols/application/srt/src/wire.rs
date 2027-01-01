//! Two network-order views of the same sixteen octets.

use bnb::{bitfield, u2, u15, u26, u31};

use crate::{Error, Header, Packet, Position};

/// Media packet layout.
//~ models ietf-sharabayko-srt#3.1
#[bitfield(u128, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Data {
    /// Clear for media.
    control: bool,

    /// Packet sequence number.
    sequence: u31,

    /// Message boundary flags.
    position: u2,

    /// In-order delivery request.
    ordered: bool,

    /// Key selector.
    key: u2,

    /// Retransmitted packet flag.
    retransmitted: bool,

    /// Message number.
    message: u26,

    /// Microseconds from the connection origin.
    timestamp: u32,

    /// Destination socket ID.
    destination: u32,
}

/// Transport control layout.
//~ models ietf-sharabayko-srt#3.2
#[bitfield(u128, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Control {
    /// Set for control.
    control: bool,

    /// Control type.
    kind: u15,

    /// Type-specific subtype.
    subtype: u16,

    /// Type-specific information.
    info: u32,

    /// Microseconds from the connection origin.
    timestamp: u32,

    /// Destination socket ID.
    destination: u32,
}

pub(super) fn read(bytes: [u8; Packet::HEADER_LEN], payload: &[u8]) -> Packet<'_> {
    let word = Data::from_bytes(bytes);
    let header = if word.control() {
        let control = Control::from_bytes(bytes);
        Header::Control {
            kind: control.kind().value(),
            subtype: control.subtype(),
            info: control.info(),
        }
    } else {
        let position = match word.position().value() {
            0 => Position::Middle,
            1 => Position::Last,
            2 => Position::First,
            _ => Position::Single,
        };
        Header::Data {
            sequence: word.sequence().value(),
            position,
            ordered: word.ordered(),
            key: word.key().value(),
            retransmitted: word.retransmitted(),
            message: word.message().value(),
        }
    };
    Packet {
        header,
        timestamp: word.timestamp(),
        destination: word.destination(),
        payload,
    }
}

pub(super) fn write(packet: &Packet<'_>) -> Result<[u8; Packet::HEADER_LEN], Error> {
    Ok(match packet.header {
        Header::Data {
            sequence,
            position,
            ordered,
            key,
            retransmitted,
            message,
        } => Data::new()
            .with_sequence(u31::try_new(sequence).map_err(|_| Error::Width("sequence", 31))?)
            .with_position(u2::new(position as u8))
            .with_ordered(ordered)
            .with_key(u2::try_new(key).map_err(|_| Error::Width("key selector", 2))?)
            .with_retransmitted(retransmitted)
            .with_message(u26::try_new(message).map_err(|_| Error::Width("message", 26))?)
            .with_timestamp(packet.timestamp)
            .with_destination(packet.destination)
            .to_bytes(),
        Header::Control {
            kind,
            subtype,
            info,
        } => Control::new()
            .with_control(true)
            .with_kind(u15::try_new(kind).map_err(|_| Error::Width("control type", 15))?)
            .with_subtype(subtype)
            .with_info(info)
            .with_timestamp(packet.timestamp)
            .with_destination(packet.destination)
            .to_bytes(),
    })
}
