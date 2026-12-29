//! Pictures of whole streams, which have to be the same as those of `FFmpeg`.

use media_h264::{Decoder, Entropy, Error, Kind, Sets, Shown, Unit, Units};
use media_picture::Picture;

/// Name, stream, and the checksum of each picture.
type Clip = (&'static str, &'static [u8], &'static [u32]);

macro_rules! clip {
    ($name:literal, $sums:expr) => {
        (
            $name,
            include_bytes!(concat!("../clips/", $name, ".h264")),
            $sums,
        )
    };
}

/// All clips. The README next to them says what is in them.
pub(crate) const ALL: [Clip; 19] = [
    clip!("random-gray-8", &[0xe0ed_101b, 0x527c_865b, 0x4814_a048]),
    clip!("random-420-8", &[0xc012_c562, 0x3e4c_7162]),
    clip!("random-420-8-lossless", &[0xdc09_6743, 0x9d7c_7ba4]),
    clip!("random-420-10", &[0x051d_94ab, 0xf0f7_8b35, 0x033c_292d]),
    clip!("random-422-8", &[0xe9f2_4f62, 0x7fde_4a6e]),
    clip!("random-444-8", &[0xcf5e_268c]),
    clip!("random-444-8-lossless", &[0xdda0_9081]),
    clip!("random-444-9", &[0x7b70_0f44, 0x9ddf_dce0, 0x60fa_a4da]),
    clip!(
        "random-cabac-gray-10",
        &[0xd62d_96db, 0x6cc0_a9ff, 0xdc7f_4dd7]
    ),
    clip!(
        "random-cabac-420-8",
        &[0xc86c_49ce, 0xa57f_164a, 0x912d_c4f0]
    ),
    clip!(
        "random-cabac-422-8-lossless",
        &[0x9acf_a800, 0x799d_a49b, 0x9bd6_a7f8]
    ),
    clip!(
        "random-cabac-422-14",
        &[0x06fd_7912, 0x831b_ce00, 0x480a_6167]
    ),
    clip!("random-cabac-444-8", &[0xf093_886f, 0xdf4d_31fc]),
    clip!(
        "random-cabac-444-9-lossless",
        &[0x34f9_1939, 0x0ea7_6df9, 0xdb71_5791]
    ),
    clip!("video-420-8", &[0xb93e_418e, 0xd774_3948]),
    clip!("video-444-10", &[0xfc97_5d74, 0xcbaa_94f3]),
    clip!("video-cabac-420-8", &[0xb93e_418e, 0xd774_3948]),
    clip!("video-cabac-420-8-x264", &[0x1399_4579, 0xafbf_3826]),
    clip!("video-cabac-422-10", &[0x8b21_1295, 0xcf5b_448f]),
];

/// Decodes all that can be decoded.
pub(crate) fn decode(stream: &[u8], most: u64) -> Vec<Shown> {
    decode_with(&mut Decoder::new(Sets::new(), most), stream)
}

/// Decodes all that can be decoded, and ends the stream.
pub(crate) fn decode_with(decoder: &mut Decoder, stream: &[u8]) -> Vec<Shown> {
    let mut pictures = Vec::new();
    for unit in Units::after_start_codes(stream)
        .into_iter()
        .flatten()
        .flatten()
    {
        // What a refused unit leaves behind shows in the picture.
        let _ = decoder.push(&unit, None);
        while let Some(shown) = decoder.next_picture() {
            pictures.push(shown);
        }
    }
    decoder.finish();
    while let Some(shown) = decoder.next_picture() {
        pictures.push(shown);
    }
    pictures
}

/// Adler-32 of all shown samples, one plane after the other, with the lowest byte first if they have more than 8 bits.
pub(crate) fn checksum(picture: &Picture) -> u32 {
    let planes = 0..picture.format().layout.planes();
    let bytes: Vec<u8> = match picture {
        Picture::Eight(frame) => planes
            .flat_map(|plane| frame.plane(plane).rows())
            .flatten()
            .copied()
            .collect(),
        Picture::Sixteen(frame) => planes
            .flat_map(|plane| frame.plane(plane).rows())
            .flatten()
            .flat_map(|sample| sample.to_le_bytes())
            .collect(),
    };
    let (mut low, mut high) = (1, 0);
    for byte in bytes {
        low = (low + u32::from(byte)) % 65_521;
        high = (high + low) % 65_521;
    }
    high * 65_536 + low
}

#[test]
fn pictures_are_the_same_as_ffmpegs() {
    for (name, stream, sums) in ALL {
        let pictures = decode(stream, 1 << 20);
        assert!(pictures.iter().all(|shown| !shown.is_damaged), "{name}");
        let found: Vec<u32> = (pictures.iter())
            .map(|shown| checksum(&shown.picture))
            .collect();
        assert_eq!(found, sums, "{name}");
    }
}

/// The first slice of a stream, and a decoder that has all that comes before it.
fn first_slice(stream: &[u8]) -> (Decoder, Unit<'_>) {
    let mut decoder = Decoder::new(Sets::new(), 1 << 20);
    for unit in Units::after_start_codes(stream).expect("a stream") {
        let unit = unit.expect("a unit");
        if unit.kind == Kind::IdrSlice {
            return (decoder, unit);
        }
        decoder.push(&unit, None).expect("a parameter set");
    }
    panic!("no slice");
}

#[test]
fn names_say_how_numbers_are_stored() {
    for (name, stream, _) in ALL {
        let mut sets = Sets::new();
        for unit in Units::after_start_codes(stream).expect("a stream") {
            let unit = unit.expect("a unit");
            if unit.kind == Kind::IdrSlice {
                let slice = sets.slice(&unit).expect("a slice");
                let has_contexts = slice.picture.entropy == Entropy::Cabac;
                assert_eq!(has_contexts, name.contains("cabac"), "{name}");
            } else {
                sets.add(&unit).expect("a parameter set");
            }
        }
    }
}

#[test]
fn slices_with_contexts_have_to_end_where_they_do() {
    for (name, stream, _) in ALL.iter().filter(|clip| clip.0.contains("cabac")) {
        let push = |bytes: &[u8]| {
            let (mut decoder, _) = first_slice(stream);
            decoder.push(&Unit::new(bytes).expect("a unit"), None)
        };
        let (_, slice) = first_slice(stream);
        assert_eq!(push(slice.bytes), Ok(()), "{name}");
        // An encoder may add words of zeros, which can be missing.
        let mut used = slice.bytes;
        while let Some(shorter) = used.strip_suffix(&[0, 0, 3]) {
            used = shorter;
        }
        assert_eq!(push(used), Ok(()), "{name}");
        let len = used.len();
        for count in (1..12).chain((12..len / 2).step_by(41)) {
            let cut = push(&used[..len - count]);
            assert!(cut.is_err(), "{name} without {count} bytes");
        }
        let longer = [slice.bytes, &[0x80]].concat();
        assert_eq!(push(&longer), Err(Error::Extra), "{name}");
    }
}

/// x264 leaves such a bit in many slices. Its clip has one in the first.
#[test]
fn a_stray_bit_after_the_end_of_a_slice_does_no_harm() {
    let mut count = 0;
    let with_contexts = |clip: &&Clip| clip.0.contains("cabac") && !clip.0.contains("x264");
    for (name, stream, _) in ALL.iter().filter(with_contexts) {
        let push = |bytes: &[u8]| {
            let (mut decoder, _) = first_slice(stream);
            decoder.push(&Unit::new(bytes).expect("a unit"), None)
        };
        let (_, slice) = first_slice(stream);
        let mut bytes = slice.bytes.to_vec();
        while bytes.ends_with(&[0, 0, 3]) {
            bytes.truncate(bytes.len() - 3);
        }
        let last = bytes.pop().expect("a byte");
        let end = last.isolate_lowest_one();
        if end == 1 {
            continue;
        }
        count += 1;
        let stray = [&bytes[..], &[last | 1]].concat();
        assert_eq!(push(&stray), Ok(()), "{name}");
        let instead = [&bytes[..], &[last - end + 1]].concat();
        assert_eq!(push(&instead), Err(Error::Extra), "{name}");
    }
    assert!(count > 3, "{count}");
}
