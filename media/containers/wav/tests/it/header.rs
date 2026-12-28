//! What a file starts and ends with, against bytes put down here by hand from the specifications.

use media_wav::{Format, Layout, WriteError};

/// The end of `KSDATAFORMAT_SUBTYPE_PCM`, {00000001-0000-0010-8000-00AA00389B71}, from its second byte pair.
const GUID: &[u8] = b"\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71";

fn format(rate: u32, channels: u16, bits: u8, speakers: Option<u32>) -> Format {
    Format {
        rate,
        channels,
        bits,
        speakers,
    }
}

/// The start of a file.
fn start(format: Format, samples: u64) -> Vec<u8> {
    let layout = Layout::new(format, samples).expect("possible");
    let start = layout.start();
    let sound = samples * u64::from(format.channels) * u64::from(format.bits.div_ceil(8));
    let size = start.len() as u64 + sound + layout.end().len() as u64;
    assert_eq!(layout.size(), size, "{format:?}, {samples} samples");
    assert_eq!(size % 2, 0, "{format:?}, {samples} samples");
    start
}

#[test]
fn cd_quality_has_the_44_byte_header() {
    let expected = [
        b"RIFF\x2C\0\0\0WAVE".as_slice(),
        // PCM, 2 channels, 44,100 a second, 176,400 bytes a second, 4 bytes each, 16 bits.
        b"fmt \x10\0\0\0\x01\0\x02\0\x44\xAC\0\0\x10\xB1\x02\0\x04\0\x10\0",
        b"data\x08\0\0\0",
    ];
    let cd = format(44_100, 2, 16, None);
    assert_eq!(start(cd, 2), expected.concat());
    let front = Some(0x3);
    assert_eq!(
        start(
            Format {
                speakers: front,
                ..cd
            },
            2
        ),
        expected.concat()
    );
}

#[test]
fn an_odd_number_of_bytes_is_filled_up() {
    let mono = format(8000, 1, 8, Some(0x4));
    let expected = [
        // The byte that fills up counts for the file, but not for the samples.
        b"RIFF\x28\0\0\0WAVE".as_slice(),
        b"fmt \x10\0\0\0\x01\0\x01\0\x40\x1F\0\0\x40\x1F\0\0\x01\0\x08\0",
        b"data\x03\0\0\0",
    ];
    assert_eq!(start(mono, 3), expected.concat());
    assert_eq!(Layout::new(mono, 3).expect("possible").end(), [0]);
    assert_eq!(Layout::new(mono, 4).expect("possible").end(), []);
}

#[test]
fn surround_sound_names_its_speakers() {
    let expected = [
        b"RIFF\x4E\0\0\0WAVE".as_slice(),
        // Extensible, 6 channels, 48,000 a second, 864,000 bytes a second, 18 bytes each, 24 bits.
        b"fmt \x28\0\0\0\xFE\xFF\x06\0\x80\xBB\0\0\0\x2F\x0D\0\x12\0\x18\0",
        // 22 more bytes: 20 of the bits count, 5.1.
        b"\x16\0\x14\0\x3F\0\0\0\x01\0",
        GUID,
        b"data\x12\0\0\0",
    ];
    let surround = format(48_000, 6, 20, Some(0x3F));
    assert_eq!(start(surround, 1), expected.concat());
}

#[test]
fn the_long_header_is_for_what_the_short_one_can_not_say() {
    let tag = |channels, bits, speakers| {
        let start = start(format(48_000, channels, bits, speakers), 1);
        u16::from_le_bytes([start[20], start[21]])
    };
    for (channels, bits, speakers, expected) in [
        (1, 8, None, 1),
        (2, 16, None, 1),
        (1, 16, Some(0x4), 1),
        // Not what one takes a short header to mean.
        (1, 16, Some(0x1), 0xFFFE),
        (2, 16, Some(0), 0xFFFE),
        (2, 16, Some(0x600), 0xFFFE),
        (3, 16, None, 0xFFFE),
        (1, 7, None, 0xFFFE),
        (1, 12, None, 0xFFFE),
        (1, 24, None, 0xFFFE),
        (2, 32, None, 0xFFFE),
    ] {
        assert_eq!(
            tag(channels, bits, speakers),
            expected,
            "{channels} channels, {bits} bits, {speakers:x?}"
        );
    }
}

#[test]
fn files_too_long_for_32_bits_are_rf64() {
    // Both sizes leave out some of the file, so one of 4 GiB and 4 bytes still fits.
    let stereo = format(48_000, 2, 16, None);
    let most = (u64::from(u32::MAX) - 1 - 36) / 4;
    let last = start(stereo, most);
    assert_eq!(last[..8], *b"RIFF\xFC\xFF\xFF\xFF");
    assert_eq!(last[36..], *b"data\xD8\xFF\xFF\xFF");

    let expected = [
        b"RF64\xFF\xFF\xFF\xFFWAVE".as_slice(),
        // 0xFFFF_FFDC bytes of samples, and 72 more after the first 8 of the file.
        b"ds64\x1C\0\0\0\x24\0\0\0\x01\0\0\0\xDC\xFF\xFF\xFF\0\0\0\0",
        b"\xF7\xFF\xFF\x3F\0\0\0\0\0\0\0\0",
        b"fmt \x10\0\0\0\x01\0\x02\0\x80\xBB\0\0\0\xEE\x02\0\x04\0\x10\0",
        b"data\xFF\xFF\xFF\xFF",
    ];
    assert_eq!(start(stereo, most + 1), expected.concat());
}

#[test]
fn rf64_counts_the_byte_that_fills_up_for_the_file_only() {
    let surround = format(96_000, 3, 24, Some(0x7));
    let expected = [
        b"RF64\xFF\xFF\xFF\xFFWAVE".as_slice(),
        // 9 bytes 2^30 + 1 times is 0x2_4000_0009. There are 96 more in the first size, and one to fill up.
        b"ds64\x1C\0\0\0\x6A\0\0\x40\x02\0\0\0\x09\0\0\x40\x02\0\0\0",
        b"\x01\0\0\x40\0\0\0\0\0\0\0\0",
        // 864,000 bytes a second.
        b"fmt \x28\0\0\0\xFE\xFF\x03\0\0\x77\x01\0\0\x2F\x0D\0\x09\0\x18\0",
        b"\x16\0\x18\0\x07\0\0\0\x01\0",
        GUID,
        b"data\xFF\xFF\xFF\xFF",
    ];
    assert_eq!(start(surround, (1 << 30) + 1), expected.concat());
}

#[test]
fn an_odd_file_changes_to_rf64_with_the_byte_that_fills_it_up() {
    // The 36 bytes before the samples count, and so does the one after them.
    let mono = format(8000, 1, 8, None);
    let is_rf64 = |samples| start(mono, samples).starts_with(b"RF64");
    let limit = u64::from(u32::MAX) - 36;
    assert!(!is_rf64(limit - 1), "0xFFFF_FFFE");
    assert!(is_rf64(limit), "0xFFFF_FFFF and one to fill up");
}

#[test]
fn what_no_header_can_state_is_refused() {
    let new = |rate, channels, bits, speakers, samples| {
        Layout::new(format(rate, channels, bits, speakers), samples).err()
    };
    for (rate, channels, bits, speakers, part) in [
        (0, 2, 16, None, "rate"),
        (48_000, 0, 16, None, "number of channels"),
        (48_000, 32_768, 16, None, "number of channels"),
        (48_000, 2, 0, None, "sample size"),
        (48_000, 2, 33, None, "sample size"),
        (48_000, 2, 16, Some(0x7), "set of speakers"),
        (1 << 30, 2, 16, None, "rate with so many channels"),
    ] {
        let refused = Some(WriteError::Format(part));
        assert_eq!(new(rate, channels, bits, speakers, 1), refused);
    }
    assert_eq!(new(48_000, 32_767, 16, None, 1), None);
    assert_eq!(new((1 << 30) - 1, 2, 16, None, 1), None);

    assert_eq!(new(48_000, 2, 16, None, 1 << 62), Some(WriteError::TooLong));
    let too_long = (u64::MAX - 80) / 4 + 1;
    assert_eq!(
        new(48_000, 2, 16, None, too_long),
        Some(WriteError::TooLong)
    );
    assert_eq!(new(48_000, 2, 16, None, too_long - 1), None);
}
