//! Boundaries between fixed fields, counted regions, and unframed media.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rtp::{Error, Extension, Header, Packet};

#[test]
fn every_truncation_of_a_header_with_sources_and_extension() {
    let mut bytes = [0_u8; 28];
    bytes[0] = 0x91;
    bytes[19] = 2;
    for n in 0..bytes.len() {
        let error = match n {
            0..12 => Error::Header,
            12..16 => Error::Sources,
            _ => Error::Extension,
        };
        assert_eq!(Packet::decode(&bytes[..n]).unwrap_err(), error, "at {n}");
    }
    assert_eq!(Packet::decode(&bytes).unwrap().payload, b"");
    bytes[0] = 0x8f;
    assert_eq!(Packet::decode(&bytes).unwrap_err(), Error::Sources);
    bytes[0] = 0x90;
    bytes[14..16].fill(0xff);
    assert_eq!(Packet::decode(&bytes).unwrap_err(), Error::Extension);
}

#[test]
fn padding_must_fit_after_sources_and_extension() {
    for tail in [&[][..], &[0], &[2], &[9, 3], &[255]] {
        let mut bytes = vec![0; 24];
        bytes[0] = 0xb1;
        bytes[19] = 1;
        bytes[23] = 1;
        bytes.extend_from_slice(tail);
        assert_eq!(Packet::decode(&bytes).unwrap_err(), Error::Padding);
    }
}

fn refuses(packet: &Packet<'_>, error: Error) {
    let mut out = vec![1, 2, 3];
    assert_eq!(packet.encoded_len(), Err(error));
    assert_eq!(packet.check_v2(), Err(error));
    assert_eq!(packet.write(&mut out), Err(error));
    assert_eq!(out, [1, 2, 3]);
}

#[test]
fn unrepresentable_fields_leave_the_output_intact() {
    let base = Packet::new(Header::new(96, 0, 0, 0), &[1]);
    let mut packet = base;
    packet.header.version = 4;
    refuses(&packet, Error::Version(4));
    packet = base;
    packet.header.payload_type = 128;
    refuses(&packet, Error::PayloadType(128));
    refuses(&base.with_csrcs(&[0; 16]), Error::SourceCount(16));
    refuses(&base.with_csrcs(&[0; 256]), Error::SourceCount(256));
    for padding in [&[0][..], &[0, 1], &[0; 256]] {
        let mut packet = base;
        packet.padding = padding;
        refuses(&packet, Error::Padding);
    }
    for n in [1, 2, 3, 5, 65536 * 4] {
        let data = vec![0; n];
        let mut packet = base;
        packet.extension = Some(Extension {
            profile: 1,
            data: &data,
        });
        refuses(&packet, Error::ExtensionSize(n));
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x5254_502d_3335_3530),
        ..ProptestConfig::default()
    })]

    #[test]
    fn any_decodable_packet_reencodes_exactly(bytes in prop::collection::vec(any::<u8>(), 0..1024)) {
        if let Ok(packet) = Packet::decode(&bytes) {
            prop_assert_eq!(packet.encoded_len().unwrap(), bytes.len());
            let mut copy = Vec::new();
            packet.write(&mut copy).unwrap();
            prop_assert_eq!(copy, bytes);
        }
    }

    #[test]
    fn built_packets_preserve_all_fields(
        pt in 0_u8..128, marked in any::<bool>(), seq in any::<u16>(),
        timestamp in any::<u32>(), owner in any::<u32>(),
        contributors in prop::collection::vec(any::<u32>(), 0..=15),
        extension in prop::option::of((any::<u16>(), prop::collection::vec(any::<[u8;4]>(), 0..16))),
        data in prop::collection::vec(any::<u8>(), 1..256), pad in any::<u8>()
    ) {
        let mut padding = vec![0; usize::from(pad)];
        if let Some(last) = padding.last_mut() {
            *last = pad;
        }
        let header = Header::new(pt, seq, timestamp, owner).marked(marked);
        let mut packet = Packet::new(header, &data).with_csrcs(&contributors);
        packet.extension = extension.as_ref().map(|(profile, words)| Extension {
            profile: *profile, data: words.as_flattened()
        });
        packet.padding = &padding;
        let mut out = vec![0x55; 16];
        packet.write(&mut out).unwrap();
        prop_assert_eq!(out.len(), packet.encoded_len().unwrap());
        let read = Packet::decode(&out).unwrap();
        let expected = match pt {
            72 | 73 => Err(Error::ReservedPayloadType(pt)),
            _ => Ok(()),
        };
        prop_assert_eq!(read.check_v2(), expected);
        prop_assert_eq!(read.header, header);
        prop_assert!(read.csrcs().eq(contributors.iter().copied()));
        prop_assert_eq!(read.extension, packet.extension);
        prop_assert_eq!(read.payload, data);
        prop_assert_eq!(read.padding, padding);
    }
}
