//! Control packets and their relationship to confirmed RTP traffic.

use std::time::Duration;

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rtp::{Error, Mp2t, Sender, SenderReport};

#[test]
fn compound_packet_counts_only_the_confirmed_payload() {
    let mut source = Sender::new(0x1234_5678, u16::MAX);
    let mut data = Vec::new();
    let mut control = Vec::with_capacity(64);
    let ptr = control.as_ptr();
    let payload = [0x47; 188];
    let send = Mp2t::new(1199, &payload).unwrap();
    send.prepare(&mut source, &mut data).unwrap().sent();

    // The report is due while the next media packet is waiting to leave.
    let pending = send.prepare(&mut source, &mut data).unwrap();
    let report = pending
        .sender()
        .report(0x0102_0304_0506_0708, 1200, "aé")
        .unwrap();
    report.write(&mut control).unwrap();
    let expected = [
        0x80, 200, 0, 6, 0x12, 0x34, 0x56, 0x78, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 4, 0xb0, 0, 0, 0, 1,
        0, 0, 0, 188, 0x81, 202, 0, 3, 0x12, 0x34, 0x56, 0x78, 1, 3, b'a', 0xc3, 0xa9, 0, 0, 0,
    ];
    assert_eq!(control, expected);
    assert_eq!(report.encoded_len(), expected.len());
    pending.sent();

    let last = source.report(0, 0, "aé").unwrap().goodbye();
    last.write(&mut control).unwrap();
    assert_eq!(last.encoded_len(), expected.len() + 8);
    assert_eq!(&control[20..28], &[0, 0, 0, 2, 0, 0, 1, 120]);
    assert_eq!(&control[28..44], &expected[28..]);
    assert_eq!(&control[44..], &[0x81, 203, 0, 1, 0x12, 0x34, 0x56, 0x78]);
    assert_eq!(control.as_ptr(), ptr);
    assert_eq!(source.next_sequence(), 1);
}

#[test]
fn cname_limit_is_measured_in_utf8_bytes() {
    let sender = Sender::new(1, 1);
    for name in ["", &"é".repeat(128), &"x".repeat(510)] {
        assert_eq!(
            sender.report(0, 0, name).unwrap_err(),
            Error::CnameLength(name.len())
        );
    }
    let mut bytes = vec![0xfe; 320];
    for length in (1..=255).rev() {
        let name = "a".repeat(length);
        let report = sender.report(0, 0, &name).unwrap();
        report.write(&mut bytes).unwrap();
        let size = 4 * (1 + usize::from(u16::from_be_bytes([bytes[30], bytes[31]])));
        assert_eq!(bytes.len(), 28 + size);
        assert_eq!(bytes.len(), report.encoded_len());
        assert_eq!(usize::from(bytes[37]), length);
        assert_eq!(&bytes[38..38 + length], name.as_bytes());
        let end = &bytes[38 + length..];
        assert!((1..=4).contains(&end.len()));
        assert!(end.iter().all(|&v| v == 0));
    }
}

#[test]
fn ntp_and_rtp_wrap_and_fractional_boundaries() {
    assert_eq!(
        SenderReport::ntp_from_unix(Duration::ZERO),
        0x83aa_7e80_0000_0000
    );
    let era = Duration::from_secs(2_085_978_496);
    assert_eq!(SenderReport::ntp_from_unix(era), 0);
    assert_eq!(
        SenderReport::ntp_from_unix(era.checked_sub(Duration::from_nanos(1)).unwrap()),
        u64::MAX - 4
    );
    assert_eq!(
        SenderReport::ntp_from_unix(era + Duration::from_millis(500)),
        0x8000_0000
    );
    assert_eq!(
        SenderReport::rtp_at(123, 90_000, Duration::from_nanos(11_111)),
        123
    );
    assert_eq!(
        SenderReport::rtp_at(u32::MAX, 90_000, Duration::from_nanos(11_112)),
        0
    );
    assert_eq!(
        SenderReport::rtp_at(9, 48_000, Duration::from_millis(750)),
        36_009
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x5254_4350_2d53_5221),
        ..ProptestConfig::default()
    })]

    #[test]
    fn report_clocks_match_split_seconds(
        base: u32, seconds: u64, nanos in 0..1_000_000_000_u32, rate: u32,
    ) {
        let dt = Duration::new(seconds, nanos);
        let stamp = SenderReport::ntp_from_unix(dt);
        let seconds_low = seconds & 0xffff_ffff;
        let part = u64::from(nanos);
        prop_assert_eq!(stamp >> 32, (seconds_low + 2_208_988_800) & 0xffff_ffff);
        let fraction = stamp & 0xffff_ffff;
        prop_assert!(fraction * 1_000_000_000 <= part << 32);
        prop_assert!((fraction + 1) * 1_000_000_000 > part << 32);
        let whole = seconds_low * u64::from(rate);
        let sub = part * u64::from(rate) / 1_000_000_000;
        let expected = (whole + sub + u64::from(base)) & 0xffff_ffff;
        prop_assert_eq!(u64::from(SenderReport::rtp_at(base, rate, dt)), expected);
    }
}
