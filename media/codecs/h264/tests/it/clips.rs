//! Pictures of whole streams, which have to be the same as those of `FFmpeg`.

use media_h264::{Decoder, Entropy, Error, Kind, Sets, Shown, SliceKind, Unit, Units};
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
pub(crate) const ALL: [Clip; 29] = [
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
    clip!(
        "random-p-gray-8",
        &[
            0xe6d1_f845,
            0x6de4_0e4b,
            0x015d_7d78,
            0xa0ee_1c2b,
            0xa1bb_122e,
            0xd2be_58ea,
            0x7bfc_c13b,
            0x9cc0_6628
        ]
    ),
    clip!(
        "random-p-gray-12-lossless",
        &[
            0xf5b4_0b07,
            0xd55c_010c,
            0xa85b_3700,
            0x209e_3cf7,
            0xe3f3_5c7a,
            0xd509_9cd2
        ]
    ),
    clip!(
        "random-p-420-8",
        &[
            0x003c_c709,
            0x7065_c7c2,
            0x3bf7_c6b4,
            0x1419_c87c,
            0xde8f_cc57,
            0x0399_cba7,
            0x530c_e2b8,
            0x2d3d_cf6c
        ]
    ),
    clip!("random-p-422-10", &[0xb19d_852b, 0xabdd_3e10]),
    clip!(
        "random-p-cabac-420-8",
        &[
            0xf592_fda1,
            0xf0d3_efcd,
            0xbcd6_fccd,
            0x6474_dfb2,
            0x3e5b_be8a
        ]
    ),
    clip!(
        "random-p-cabac-420-14",
        &[
            0x4918_cccd,
            0xabc7_792b,
            0x4043_0d29,
            0xb8a8_71a3,
            0x8312_ed70,
            0xfac5_2e2d
        ]
    ),
    clip!(
        "random-p-cabac-422-10-lossless",
        &[
            0xbf75_d55d,
            0xc646_53f6,
            0x1206_ad16,
            0xc6bf_903f,
            0xf1e4_6245,
            0x2e53_238a,
            0xb7c2_7f92,
            0xbbec_9e72
        ]
    ),
    clip!(
        "random-p-cabac-444-8",
        &[
            0xbc21_9e72,
            0x30bf_c86a,
            0x93c8_a182,
            0x2dbc_b6bf,
            0xd017_bb73
        ]
    ),
    clip!("video-420-8", &[0xb93e_418e, 0xd774_3948]),
    clip!("video-444-10", &[0xfc97_5d74, 0xcbaa_94f3]),
    clip!("video-cabac-420-8", &[0xb93e_418e, 0xd774_3948]),
    clip!("video-cabac-420-8-x264", &[0x1399_4579, 0xafbf_3826]),
    clip!("video-cabac-422-10", &[0x8b21_1295, 0xcf5b_448f]),
    clip!(
        "video-p-420-8-x264",
        &[
            0x303b_2ce9,
            0x22ee_085d,
            0x03d0_fd54,
            0x8dda_cbbb,
            0x10f8_8978,
            0xaa78_5bf4,
            0x2e7d_169a,
            0xb7a9_eaa8,
            0x1862_cd2a,
            0x5a97_c277
        ]
    ),
    clip!(
        "video-p-cabac-420-8-x264",
        &[
            0xf2e7_6288,
            0x01c3_3a7f,
            0x9aa3_26cc,
            0xe492_f70f,
            0xddbb_a9e0,
            0x9efd_7875,
            0xea59_3539,
            0x6df4_ff7e,
            0xaa0c_dce0,
            0x04c6_d04a
        ]
    ),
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
fn names_say_what_is_in_a_clip() {
    for (name, stream, _) in ALL {
        let mut sets = Sets::new();
        let mut has_dependent = false;
        for unit in Units::after_start_codes(stream).expect("a stream") {
            let unit = unit.expect("a unit");
            if matches!(unit.kind, Kind::Slice | Kind::IdrSlice) {
                let slice = sets.slice(&unit).expect("a slice");
                let has_contexts = slice.picture.entropy == Entropy::Cabac;
                assert_eq!(has_contexts, name.contains("cabac"), "{name}");
                has_dependent |= slice.kind == SliceKind::P;
            } else {
                sets.add(&unit).expect("a parameter set");
            }
        }
        assert_eq!(has_dependent, name.contains("-p-"), "{name}");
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
