//! Independently constructed video parameter sets (section 7.3.2.1).

use media_h265::{Error, Unit, VideoSet};
use proptest::prelude::*;

use crate::put::Put;

fn header(layers: u32, sublayers: u32) -> Put {
    Put::default()
        .bits("0101 1 1")
        .u(6, layers - 1)
        .u(3, sublayers - 1)
        .bits("1")
        .u(16, 0xffff)
        .profile()
}

fn read(data: &Put) -> Result<VideoSet, Error> {
    let bytes = data.clone().finish(32);
    VideoSet::new(&Unit::new(&bytes)?)
}

/// Only one layer set, no clock and no extension.
fn end(data: Put) -> Put {
    data.u(6, 0).ue(0).bits("0 0")
}

#[test]
fn a_single_set_of_limits_can_describe_all_sublayers() {
    // A profile for sublayer 0, a level for 1 and both for 2. The remaining
    // ten bits after the presence flags are reserved.
    let start = header(1, 4)
        .bits("10 01 11")
        .u(10, 0)
        .u(32, 0)
        .u(32, 0)
        .u(24, 0)
        .u(8, 30)
        .u(32, 0)
        .u(32, 0)
        .u(24, 0)
        .u(8, 60);
    let set = read(&end(start.bits("0").ue(3).ue(3).ue(u32::MAX - 1))).unwrap();
    assert_eq!(set.id, 5);
    assert_eq!((set.profile.profile, set.profile.level), (1, 93));
    assert_eq!(set.profile.constraints, [0xb0, 0, 0, 0, 0, 0]);
    assert_eq!(set.layer_sets, [1]);
    assert_eq!(set.timing, None);
    assert_eq!(set.extension_bits, None);
    assert_eq!(set.ordering.len(), 4);
    for layer in set.ordering {
        assert_eq!((layer.buffering, layer.reorder), (4, 3));
        assert_eq!(layer.max_latency(), Some(1_u64 << 32));
    }
}

#[test]
fn the_limits_increase_with_the_sublayer() {
    let start = header(1, 2).u(16, 0).bits("1").ue(2).ue(1).ue(0);
    let last = |slots, reorder| read(&end(start.clone().ue(slots).ue(reorder).ue(1)));
    let limits = last(15, 14).unwrap().ordering;
    assert_eq!(limits[0].max_latency(), None);
    assert_eq!(limits[1].max_latency(), Some(14));
    for (slots, reorder) in [(16, 14), (1, 1), (3, 0), (4, 5)] {
        assert!(matches!(last(slots, reorder), Err(Error::Value(_))));
    }
    let invalid = header(1, 8);
    assert_eq!(read(&invalid), Err(Error::Value("max_sub_layers_minus1")));
    let invalid = Put::default().bits("0000 1 1 000000 000 0");
    assert_eq!(
        read(&invalid),
        Err(Error::Value("temporal_id_nesting_flag"))
    );
}

fn sets() -> Put {
    header(2, 1).bits("0").ue(0).ue(0).ue(0).u(6, 2).ue(1)
}

#[test]
fn schedules_can_share_their_common_parameters() {
    let mut data = sets()
        .bits("101 1")
        .u(32, 1001)
        .u(32, 60_000)
        .bits("1")
        .ue(1)
        .ue(2);

    // Both NAL and VCL buffering, with sub-picture timing and one
    // fixed-rate buffer per schedule. Each has four values plus cbr_flag.
    data = data.ue(0).bits("11 1").u(19, 0).u(12, 0).u(15, 0);
    data = data.bits("1").ue(0).ue(0);
    for _ in 0..2 {
        data = data.ue(2).ue(3).ue(4).ue(5).bits("0");
    }

    // Replacing the common fields leaves only a NAL schedule. It has
    // two buffers, each without the sub-picture fields of layer set 0.
    let mut replaced = data
        .clone()
        .ue(1)
        .bits("1 10 0")
        .u(8, 0)
        .u(15, 0)
        .bits("01")
        .ue(3)
        .ue(1);
    for value in [4, 8] {
        replaced = replaced.ue(value).ue(value).bits("0");
    }
    let alternate = read(&replaced.bits("0")).unwrap();
    assert_eq!(alternate.extension_bits, None);

    // Layer set 1 inherits the common fields. Low delay infers one buffer.
    data = data.ue(1).bits("0 00 1");
    for _ in 0..2 {
        data = data.ue(5).ue(6).ue(7).ue(8).bits("1");
    }
    data = data.bits("1 01101");
    let video = read(&data).unwrap();
    assert_eq!(video.timing, alternate.timing);
    assert_eq!(video.layer_sets, [1, 5]);
    assert_eq!(video.extension_bits, Some(5));
    let clock = video.timing.unwrap();
    assert_eq!((clock.units_in_tick, clock.time_scale), (1001, 60_000));
    assert_eq!(clock.ticks_per_poc, Some(2));
}

#[test]
fn counts_are_checked_before_reading_or_allocating() {
    let invalid = |data| assert!(matches!(read(&data), Err(Error::Value(_))));
    for mask in ["000", "100", "111"] {
        invalid(sets().bits(mask));
    }
    let timing = sets().bits("101 1");
    invalid(timing.clone().u(32, 0).u(32, 1));
    invalid(timing.clone().u(32, 1).u(32, 0));
    let clock = timing.u(32, 1).u(32, 1).bits("0");
    invalid(clock.clone().ue(u32::MAX - 1));
    invalid(clock.clone().ue(1).ue(2));
    invalid(clock.clone().ue(1).ue(0).bits("00 1").ue(2048));
    invalid(clock.ue(1).ue(0).bits("00 1").ue(0).ue(32));
    invalid(header(1, 1).bits("0").ue(0).ue(0).ue(0).u(6, 0).ue(1024));
}

#[test]
fn a_stop_bit_cannot_finish_an_incomplete_field() {
    let data = sets().bits("101 0 0");
    assert!(read(&data).is_ok());
    assert_eq!(read(&data.clone().bits("0")), Err(Error::Extra));
    let short = sets().bits("101 0");
    assert_eq!(read(&short), Err(Error::Short));

    let mut bytes = data.finish(32);
    for end in 2..bytes.len() {
        let unit = Unit::new(&bytes[..end]).unwrap();
        assert!(VideoSet::new(&unit).is_err(), "{end}");
    }
    bytes[1] = 9;
    let unit = Unit::new(&bytes).unwrap();
    assert_eq!(VideoSet::new(&unit), Err(Error::Layer(1)));
    bytes[0] = 0x42;
    let unit = Unit::new(&bytes).unwrap();
    assert_eq!(VideoSet::new(&unit), Err(Error::Value("nal_unit_type")));
}

proptest! {
    #[test]
    fn arbitrary_suffixes_keep_the_number_of_layers_bounded(
        tail in prop::collection::vec(any::<u8>(), 0..256)
    ) {
        let mut fields = header(2, 1);
        for byte in tail {
            fields = fields.u(8, u32::from(byte));
        }
        if let Ok(set) = read(&fields) {
            prop_assert_eq!(set.ordering.len(), 1);
            prop_assert!((1..=1024).contains(&set.layer_sets.len()));
        }
    }
}
