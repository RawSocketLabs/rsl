//! How packets are split into frames.

use media_opus::{Bandwidth, Error, Mode, Packet};

/// The first byte of a packet for one frame of 20 ms of full bandwidth and one channel.
const ONE: u8 = 31 << 3;

/// The same for two frames of the same size.
const TWO: u8 = ONE + 1;

/// The same for two of which the first has its size in front.
const DIFFERENT: u8 = ONE + 2;

/// The same for as many as the next byte says.
const COUNTED: u8 = ONE + 3;

/// The size of each frame of a packet.
fn sizes(bytes: &[u8]) -> Result<Vec<usize>, Error> {
    Ok(Packet::read(bytes)?.frames().map(<[u8]>::len).collect())
}

/// A packet with these bytes at its start, and then this many zeros.
fn with(start: &[u8], zeros: usize) -> Vec<u8> {
    [start, &vec![0; zeros]].concat()
}

/// Table 2, row by row.
#[test]
fn the_first_byte_says_how_it_was_encoded() {
    const SPEECH: &[u16] = &[480, 960, 1920, 2880];
    const SHORT: &[u16] = &[480, 960];
    const MUSIC: &[u16] = &[120, 240, 480, 960];
    let table = [
        (0, Mode::Silk, Bandwidth::Narrow, SPEECH),
        (4, Mode::Silk, Bandwidth::Medium, SPEECH),
        (8, Mode::Silk, Bandwidth::Wide, SPEECH),
        (12, Mode::Hybrid, Bandwidth::SuperWide, SHORT),
        (14, Mode::Hybrid, Bandwidth::Full, SHORT),
        (16, Mode::Celt, Bandwidth::Narrow, MUSIC),
        (20, Mode::Celt, Bandwidth::Wide, MUSIC),
        (24, Mode::Celt, Bandwidth::SuperWide, MUSIC),
        (28, Mode::Celt, Bandwidth::Full, MUSIC),
    ];
    let mut rows = 0;
    for (start, mode, bandwidth, lengths) in table {
        for (config, &samples) in (start..).zip(lengths) {
            for is_stereo in [false, true] {
                let first = (config << 3) + if is_stereo { 4 } else { 0 };
                let bytes = [first, 1, 2];
                let packet = Packet::read(&bytes).unwrap();
                assert_eq!((packet.mode(), packet.bandwidth()), (mode, bandwidth));
                assert_eq!(packet.is_stereo(), is_stereo, "config {config}");
                assert_eq!(packet.frame_samples(), samples, "config {config}");
                assert_eq!(packet.samples(), samples.into(), "config {config}");
                rows += 1;
            }
        }
    }
    assert_eq!(rows, 64);
}

#[test]
fn one_frame_takes_all_bytes() {
    let packet = Packet::read(&[ONE, 7, 8, 9]).unwrap();
    assert!(packet.frames().eq([[7, 8, 9]]));
    // One without any bytes is a frame too.
    assert_eq!(sizes(&[ONE]), Ok(vec![0]));
    assert_eq!(sizes(&[]), Err(Error::Short));
}

#[test]
fn two_frames_of_the_same_size() {
    let packet = Packet::read(&[TWO, 1, 2, 3, 4]).unwrap();
    assert!(packet.frames().eq([[1, 2], [3, 4]]));
    assert_eq!(packet.samples(), 1920);
    assert_eq!(sizes(&[TWO]), Ok(vec![0, 0]));
    assert_eq!(sizes(&[TWO, 1]), Err(Error::Uneven));
}

#[test]
fn two_frames_of_which_one_has_its_size() {
    let packet = Packet::read(&[DIFFERENT, 1, 10, 20, 30]).unwrap();
    assert!(packet.frames().eq([&[10][..], &[20, 30]]));
    // The only one with two bytes is that of two empty frames.
    assert_eq!(sizes(&[DIFFERENT, 0]), Ok(vec![0, 0]));
    assert_eq!(sizes(&[DIFFERENT, 1]), Err(Error::Short));
    assert_eq!(sizes(&[DIFFERENT, 252]), Err(Error::Short));
    assert_eq!(sizes(&[DIFFERENT]), Err(Error::Short));
}

/// Section 3.2.1: from 252 on, a second byte counts four times.
#[test]
fn a_size_of_two_bytes() {
    assert_eq!(sizes(&with(&[DIFFERENT, 251], 251)), Ok(vec![251, 0]));
    assert_eq!(sizes(&with(&[DIFFERENT, 252, 0], 253)), Ok(vec![252, 1]));
    assert_eq!(sizes(&with(&[DIFFERENT, 253, 1], 257)), Ok(vec![257, 0]));
    assert_eq!(
        sizes(&with(&[DIFFERENT, 255, 255], 1275)),
        Ok(vec![1275, 0])
    );
    assert_eq!(
        sizes(&with(&[DIFFERENT, 255, 255], 1274)),
        Err(Error::Short)
    );
}

#[test]
fn a_frame_has_at_most_1275_bytes() {
    let large = Err(Error::LargeFrame(1276));
    assert_eq!(sizes(&with(&[ONE], 1275)), Ok(vec![1275]));
    assert_eq!(sizes(&with(&[ONE], 1276)), large);
    assert_eq!(sizes(&with(&[TWO], 2550)), Ok(vec![1275; 2]));
    assert_eq!(sizes(&with(&[TWO], 2552)), large);
    assert_eq!(sizes(&with(&[DIFFERENT, 0], 1276)), large);
    assert_eq!(sizes(&with(&[COUNTED, 3], 3828)), large);
    assert_eq!(sizes(&with(&[COUNTED, 0x80 + 1], 1276)), large);
    // More than sizes are kept in.
    assert_eq!(sizes(&with(&[ONE], 70_000)), Err(Error::LargeFrame(70_000)));
}

#[test]
fn any_number_of_frames_of_the_same_size() {
    let packet = Packet::read(&[COUNTED, 3, 1, 2, 3, 4, 5, 6]).unwrap();
    assert!(packet.frames().eq([[1, 2], [3, 4], [5, 6]]));
    assert_eq!(packet.samples(), 2880);
    assert_eq!(sizes(&[COUNTED, 3]), Ok(vec![0; 3]));
    assert_eq!(sizes(&[COUNTED, 3, 0, 0]), Err(Error::Uneven));
    assert_eq!(sizes(&[COUNTED]), Err(Error::Short));
}

#[test]
fn any_number_of_frames_that_have_their_sizes() {
    let packet = Packet::read(&[COUNTED, 0x80 + 3, 2, 0, 1, 2, 3, 4, 5]).unwrap();
    assert!(packet.frames().eq([&[1, 2][..], &[], &[3, 4, 5]]));
    assert_eq!(sizes(&[COUNTED, 0x80 + 1]), Ok(vec![0]));
    assert_eq!(sizes(&[COUNTED, 0x80 + 3, 2, 1, 9, 9]), Err(Error::Short));
    assert_eq!(sizes(&[COUNTED, 0x80 + 3, 2]), Err(Error::Short));
}

/// Section 3.2.5: a byte of 255 stands for 254 and one more such byte.
#[test]
fn padding_is_no_part_of_a_frame() {
    const PADDED: u8 = 0x40;
    let packet = Packet::read(&[COUNTED, PADDED + 2, 3, 1, 2, 9, 9, 9]).unwrap();
    assert!(packet.frames().eq([[1], [2]]));
    // With sizes, the padding comes before those.
    let packet = Packet::read(&[COUNTED, 0x80 + PADDED + 2, 1, 2, 1, 2, 3, 9]).unwrap();
    assert!(packet.frames().eq([&[1, 2][..], &[3]]));

    let one = COUNTED;
    assert_eq!(sizes(&with(&[one, PADDED + 1, 254], 260)), Ok(vec![6]));
    assert_eq!(sizes(&with(&[one, PADDED + 1, 255, 0], 260)), Ok(vec![6]));
    assert_eq!(sizes(&with(&[one, PADDED + 1, 255, 1], 260)), Ok(vec![5]));
    assert_eq!(
        sizes(&with(&[one, PADDED + 1, 255, 255, 1], 510)),
        Ok(vec![1])
    );
    assert_eq!(sizes(&[one, PADDED + 1, 0]), Ok(vec![0]));

    assert_eq!(sizes(&[one, PADDED + 1, 2, 0]), Err(Error::Short));
    assert_eq!(sizes(&[one, PADDED + 1]), Err(Error::Short));
    // What says that more follows is the last byte before the padding.
    assert_eq!(
        sizes(&with(&[one, PADDED + 1, 255], 254)),
        Err(Error::Short)
    );
}

#[test]
fn a_packet_lasts_at_most_120_ms() {
    // 60 ms, 20 ms and 2.5 ms.
    for (config, most) in [(3, 2), (31, 6), (28, 48)] {
        let first = (config << 3) + 3;
        assert_eq!(sizes(&[first, most]), Ok(vec![0; most.into()]));
        let each = 5760 / u32::from(most);
        let long = Error::LongPacket(5760 + each);
        assert_eq!(sizes(&[first, most + 1]), Err(long));
    }
    assert_eq!(sizes(&[COUNTED, 0]), Err(Error::Value("number of frames")));
}

/// Containers ask for it with only the start of a packet at hand.
#[test]
fn two_bytes_tell_how_long_a_packet_lasts() {
    assert_eq!(Packet::samples_of(&[ONE]), Ok(960));
    assert_eq!(Packet::samples_of(&[TWO]), Ok(1920));
    assert_eq!(Packet::samples_of(&[TWO, 1]), Ok(1920));
    assert_eq!(Packet::samples_of(&[DIFFERENT, 255]), Ok(1920));
    // The flags next to the count don't matter.
    assert_eq!(Packet::samples_of(&[COUNTED, 0xC0 + 5]), Ok(4800));
    assert_eq!(
        Packet::samples_of(&[COUNTED, 0xC0 + 7]),
        Err(Error::LongPacket(6720))
    );
    assert_eq!(Packet::samples_of(&[COUNTED]), Err(Error::Short));
    assert_eq!(Packet::samples_of(&[]), Err(Error::Short));
}
