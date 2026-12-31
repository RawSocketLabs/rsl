//! Decoder configurations with and without out-of-band parameter sets.

use media_h265::{Error, Kind, Setup, SizeLen};

fn header(width: u8, arrays: u8) -> Vec<u8> {
    let mut header = vec![0; 23];
    header[0] = 1;
    header[21] = 0xf8 | (width - 1);
    header[22] = arrays;
    header
}

#[test]
fn the_profile_preserves_unknown_flags_and_needs_no_arrays() {
    let mut record = header(4, 1);
    record[1..13].copy_from_slice(&[0xa5, 0x80, 2, 0, 1, 0xb0, 0, 0x12, 3, 0, 0x85, 153]);
    let general = Setup::profile(&record).unwrap();
    assert_eq!((general.space, general.profile, general.level), (2, 5, 153));
    assert!(general.high_tier);
    assert_eq!(general.compatibility, 0x8002_0001);
    assert_eq!(general.constraints, [0xb0, 0, 0x12, 3, 0, 0x85]);
    for profile in 0..=255 {
        assert_eq!(
            general.compatible_with(profile),
            matches!(profile, 0 | 14 | 31)
        );
    }
    for end in 0..23 {
        assert_eq!(Setup::profile(&record[..end]), Err(Error::Short));
    }
    assert_eq!(Setup::new(&record), Err(Error::Short));
    record.extend([0xa1, 0, 0]);
    assert_eq!(Setup::new(&record).unwrap().profile, general);
    record[0] = 2;
    assert_eq!(Setup::profile(&record), Err(Error::Version(2)));
}

#[test]
fn packet_and_array_sizes_are_independent() {
    for width in [SizeLen::One, SizeLen::Two, SizeLen::Three, SizeLen::Four] {
        let mut record = header(width as u8, 3);
        record.extend([0xa1, 0, 0]);
        record.extend([0x22, 0, 2, 0, 2, 0x44, 1, 0, 3, 0x44, 3, 0x80]);
        record.extend([0xa7, 0, 1, 0, 2, 0x4e, 1]);

        // Check each length field and each cut inside a unit, including
        // after the final two-byte header has only one byte.
        for end in 0..record.len() {
            assert_eq!(Setup::new(&record[..end]), Err(Error::Short));
        }
        record.extend([0xfe, 0xff]);
        let setup = Setup::new(&record).unwrap();
        assert_eq!(setup.size_len, width);
        assert_eq!(setup.extra, [0xfe, 0xff]);
        let [empty, pictures, message] = setup.arrays.as_slice() else {
            panic!("three arrays");
        };
        assert_eq!(empty.kind, Kind::SequenceSet);
        assert!(empty.complete);
        assert_eq!(
            (empty.count, empty.offset, empty.units().count()),
            (0, 23, 0)
        );
        assert_eq!(pictures.kind, Kind::PictureSet);
        assert!(!pictures.complete);
        assert_eq!((pictures.count, pictures.offset), (2, 26));
        let mut units = pictures.units();
        let first = units.next().unwrap().unwrap();
        assert!(std::ptr::eq(first.bytes, &raw const record[31..33]));
        assert_eq!(units.next().unwrap().unwrap().temporal, 2);
        assert_eq!(units.next(), None);
        assert_eq!(message.kind, Kind::PrefixSei);
        assert_eq!((message.count, message.offset), (1, 38));
        assert!(message.complete);
    }
}

#[test]
fn empty_configuration_and_unknown_units_remain_distinct() {
    let mut record = header(4, 0);
    assert_eq!(Setup::new(&record).unwrap().arrays, []);
    record[22] = 1;
    record.extend([0xbf, 0, 1, 0, 2, 0x7e, 1]);
    let setup = Setup::new(&record).unwrap();
    assert_eq!(setup.arrays[0].kind, Kind::Other(63));
    let unit = setup.arrays[0].units().next().unwrap().unwrap();
    assert_eq!(unit.kind, Kind::Other(63));
}

#[test]
fn the_count_does_not_allocate_a_list_of_units() {
    let mut record = header(1, 1);
    record.extend([32, 255, 255]);
    assert_eq!(Setup::new(&record), Err(Error::Short));
    for _ in 0..u16::MAX {
        record.extend([0, 2, 0x40, 1]);
    }
    let setup = Setup::new(&record).unwrap();
    assert_eq!(setup.arrays[0].units().count(), usize::from(u16::MAX));
}

#[test]
fn bad_record_headers_and_mislabeled_units_fail() {
    assert_eq!(Setup::new(&[2]), Err(Error::Version(2)));
    for (array, error) in [
        (&[32, 0, 1, 0, 0][..], Error::Short),
        (&[32, 0, 1, 0, 1, 0x40], Error::Short),
        (&[32, 0, 1, 0, 2, 0x42, 1], Error::Value("NAL_unit_type")),
        (
            &[32, 0, 1, 0, 2, 0x40, 0],
            Error::Value("nuh_temporal_id_plus1"),
        ),
    ] {
        let mut record = header(2, 1);
        record.extend_from_slice(array);
        assert_eq!(Setup::new(&record), Err(error));
    }
}
