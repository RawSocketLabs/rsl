//! Activation, replacement and invalidation of parameter sets.

use media_h265::{Error, Sets, Setup, Unit};

use crate::put::Put;

fn add(sets: &mut Sets, bytes: &[u8]) -> Result<(), Error> {
    sets.add(&Unit::new(bytes)?)
}

fn headers() -> [Vec<u8>; 3] {
    [
        Put::picture(0, 5).finish(34),
        Put::sequence(5, 72, 40, 10).finish(33),
        Put::video(4, 1, 0).finish(32),
    ]
}

fn complete() -> Sets {
    let mut sets = Sets::new();
    for bytes in headers() {
        add(&mut sets, &bytes).unwrap();
    }
    sets
}

#[test]
fn parameter_set_ids_are_readable_before_activation() {
    for (data, expected) in headers().into_iter().zip([0, 5, 0]) {
        let unit = Unit::new(&data).unwrap();
        assert_eq!(unit.parameter_set_id(), Some(expected));
        let mut other = data;
        other[1] = 9;
        assert_eq!(Unit::new(&other).unwrap().parameter_set_id(), None);
    }
    assert_eq!(Unit::new(&[68, 1]).unwrap().parameter_set_id(), None);
    assert_eq!(Unit::new(&[2, 1, 128]).unwrap().parameter_set_id(), None);
}

#[test]
fn parameter_sets_can_arrive_in_reverse_order() {
    let mut sets = Sets::new();
    let [picture, sequence, video] = headers();
    assert_eq!(sets.resolve(0).unwrap_err(), Error::MissingPicture(0));
    add(&mut sets, &picture).unwrap();
    assert_eq!(sets.resolve(0).unwrap_err(), Error::MissingSequence(5));
    add(&mut sets, &sequence).unwrap();
    assert_eq!(sets.resolve(0).unwrap_err(), Error::MissingVideo(0));
    add(&mut sets, &video).unwrap();
    let first = sets.resolve(0).unwrap();
    assert_eq!(first.sequence.format().unwrap().width, 72);
    assert_eq!(first.grid.columns(), [0, 5]);
    assert_eq!(first.grid.rows(), [0, 3]);

    // The PPS stays in place as its sequence is replaced.
    let change = Put::sequence(5, 1920, 1088, 8).finish(33);
    add(&mut sets, &change).unwrap();
    let next = sets.resolve(0).unwrap();
    assert_eq!(next.grid.columns(), [0, 120]);
    assert_eq!(next.grid.rows(), [0, 68]);
    assert_eq!(next.sequence.luma_bits, 8);
    add(&mut sets, &picture).unwrap();
    assert_eq!(sets.sequences().count(), 1);
    assert_eq!(sets.pictures().count(), 1);
    assert_eq!(sets.videos().count(), 1);
}

#[test]
fn cross_set_constraints_are_checked_again_after_replacement() {
    let mut sets = complete();
    let picture = Put::default()
        .ue(0)
        .ue(5)
        .bits("0 0 000 0 0")
        .ue(0)
        .ue(0)
        .se(-38)
        .bits("0 0 0")
        .se(0)
        .se(0)
        .bits("0 0 0 0 0 0 0 0 0 0")
        .ue(0)
        .bits("0 0");
    add(&mut sets, &picture.finish(34)).unwrap();
    assert_eq!(sets.resolve(0).unwrap().picture.initial_qp, -12);
    add(&mut sets, &Put::sequence(5, 72, 40, 8).finish(33)).unwrap();
    assert_eq!(
        sets.resolve(0).unwrap_err(),
        Error::Value("init_qp_minus26")
    );
    add(&mut sets, &headers()[1]).unwrap();

    for (video, field) in [
        (Put::video(3, 1, 0), "sps_max_dec_pic_buffering_minus1"),
        (Put::video(4, 0, 0), "sps_max_num_reorder_pics"),
        (Put::video(4, 1, 1), "sps_max_latency_increase_plus1"),
    ] {
        add(&mut sets, &video.finish(32)).unwrap();
        assert_eq!(sets.resolve(0).unwrap_err(), Error::Value(field));
    }
    add(&mut sets, &headers()[2]).unwrap();
    assert!(sets.resolve(0).is_ok());
}

#[test]
fn invalid_replacements_invalidate_only_the_named_set_until_it_returns() {
    let mut sets = complete();
    add(&mut sets, &Put::picture(63, 5).finish(34)).unwrap();
    let damaged = [
        (Put::default().ue(0).finish(34), Error::MissingPicture(0)),
        (
            Put::default().bits("0000 000 1").profile().ue(5).finish(33),
            Error::MissingSequence(5),
        ),
        (Put::default().u(4, 0).finish(32), Error::MissingVideo(0)),
    ];
    for ((bad, missing), good) in damaged.into_iter().zip(headers()) {
        assert!(add(&mut sets, &bad).is_err());
        assert_eq!(sets.resolve(0).unwrap_err(), missing);
        assert!(sets.pictures().any(|p| p.id == 63));
        add(&mut sets, &good).unwrap();
        assert!(sets.resolve(0).is_ok());
    }
    let ids: Vec<_> = sets.pictures().map(|p| p.id).collect();
    assert_eq!(ids, [0, 63]);
}

#[test]
fn damage_after_the_id_cannot_reuse_old_geometry() {
    for suffix in [&[0][..], &[0, 0, 3, 4], &[0, 0, 1], &[0, 0, 3]] {
        let mut sets = complete();
        let mut sequence = headers()[1].clone();
        sequence.extend_from_slice(suffix);
        assert!(add(&mut sets, &sequence).is_err());
        assert_eq!(sets.resolve(0).unwrap_err(), Error::MissingSequence(5));
    }
}

#[test]
fn even_the_longest_profile_can_precede_a_damaged_replacement() {
    let mut sets = complete();
    add(&mut sets, &Put::sequence(15, 16, 16, 8).finish(33)).unwrap();
    let mut bad = Put::default()
        .bits("0000 110 1")
        .profile()
        .bits("111111111111 0000");
    for _ in 0..6 {
        bad = bad.profile();
    }
    assert!(add(&mut sets, &bad.ue(15).finish(33)).is_err());
    assert_eq!(sets.sequences().map(|s| s.id).collect::<Vec<_>>(), [5]);
    assert!(sets.resolve(0).is_ok());
}

#[test]
fn a_forbidden_sublayer_count_still_locates_the_sequence_id() {
    for flags in [0, 0xfffc] {
        let mut sets = complete();
        let mut data = Put::default().bits("0000 111 1").profile().u(16, flags);
        if flags != 0 {
            for _ in 0..7 {
                data = data.profile();
            }
        }
        assert_eq!(
            add(&mut sets, &data.ue(5).finish(33)),
            Err(Error::Value("max_sub_layers_minus1"))
        );
        assert_eq!(sets.resolve(0).unwrap_err(), Error::MissingSequence(5));
    }
}

#[test]
fn unidentified_and_other_layer_units_cannot_displace_a_base_set() {
    let mut sets = complete();
    for mut data in headers() {
        data[1] = 9;
        assert_eq!(add(&mut sets, &data), Err(Error::Layer(1)));
    }
    for number in [32, 33, 34] {
        assert!(add(&mut sets, &Put::default().finish(number)).is_err());
    }
    add(&mut sets, &[0x46, 1, 0x10]).unwrap();
    assert!(sets.resolve(0).is_ok());
}

#[test]
fn configuration_arrays_and_stream_units_have_the_same_effect() {
    let mut data = vec![0; 23];
    data[0] = 1;
    data[22] = 4;
    for bytes in headers().into_iter().chain([vec![0x4e, 1, 0x80]]) {
        data.extend([bytes[0] >> 1, 0, 1]);
        data.extend(u16::try_from(bytes.len()).unwrap().to_be_bytes());
        data.extend(bytes);
    }
    let setup = Setup::new(&data).unwrap();
    let sets = Sets::from_setup(&setup).unwrap();
    assert_eq!(
        sets.resolve(0).unwrap().grid,
        complete().resolve(0).unwrap().grid
    );
}
