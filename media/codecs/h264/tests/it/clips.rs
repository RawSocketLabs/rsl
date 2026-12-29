//! Pictures of whole streams, which have to be the same as those of `FFmpeg`.

use media_h264::{
    Decoder, Entropy, Error, Interlacing, Kind, Sets, Shown, SliceKind, Structure, Unit, Units,
};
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
pub(crate) const ALL: [Clip; 56] = [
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
    clip!(
        "random-b-420-8",
        &[
            0xc77c_ac32,
            0xdcd0_8bec,
            0xe56a_646a,
            0xd126_f631,
            0x4e3a_6881
        ]
    ),
    clip!(
        "random-b-cabac-420-8",
        &[0x9b5a_2ddd, 0xa439_31b8, 0x9321_1c37, 0xa3a9_260c]
    ),
    clip!(
        "random-b-422-10",
        &[
            0xfeb8_9438,
            0x29e7_60a2,
            0x0f8a_0aa5,
            0xa219_16ef,
            0xc933_a655,
            0x5cae_96ae,
            0x0e65_bf8f
        ]
    ),
    clip!(
        "random-b-cabac-444-8",
        &[
            0x6aed_8f07,
            0xad52_7365,
            0x17ae_8f5c,
            0xcb96_7eda,
            0x1b3e_901a,
            0xd74c_0706
        ]
    ),
    clip!(
        "random-b-cabac-gray-8",
        &[
            0x1650_59cf,
            0xddfb_2fa9,
            0x0e4b_4014,
            0xde25_0bc7,
            0x4acc_a04d,
            0xfe23_ef87,
            0xf11d_f341,
            0x65f6_e965
        ]
    ),
    clip!(
        "random-b-cabac-420-14",
        &[
            0xb842_79ef,
            0x92c3_24c0,
            0x51e2_89f6,
            0x020f_2681,
            0x8767_c506,
            0xd7fc_76e5,
            0x7036_7a54
        ]
    ),
    clip!(
        "random-b-cabac-420-14-lossless",
        &[
            0x0657_1499,
            0x939d_ef23,
            0xc8cf_039e,
            0x219f_1996,
            0xe288_7950,
            0xd9af_fe52
        ]
    ),
    clip!(
        "random-b-420-14",
        &[
            0x1f64_3040,
            0x116f_5a6b,
            0xadcb_2c69,
            0x0e75_5305,
            0xbd8f_798d
        ]
    ),
    clip!(
        "random-fields-420-8",
        &[0x4f1a_2b13, 0xa48d_ba89, 0x91ca_9c73]
    ),
    clip!(
        "random-p-fields-422-10",
        &[0x05fa_7985, 0x6f34_8e66, 0xeb70_b30a]
    ),
    clip!(
        "random-p-fields-cabac-420-8-lossless",
        &[
            0x1063_003c,
            0xade4_001c,
            0x70ba_005e,
            0xb059_fe6f,
            0xfe88_fe81,
            0xfedc_002d
        ]
    ),
    clip!(
        "random-b-fields-420-8",
        &[0x2911_c474, 0x0a98_7c23, 0x4c7a_8201, 0xf8e7_bae2]
    ),
    clip!(
        "random-b-fields-cabac-420-8",
        &[0xa459_b692, 0x9b73_dcf5, 0x674e_a0e4, 0x669e_8afb]
    ),
    clip!(
        "random-b-fields-cabac-444-9-lossless",
        &[0xf4d7_9f5f, 0x3848_87bb, 0xe81a_82a3, 0xa36b_50ca]
    ),
    clip!(
        "random-b-fields-cabac-gray-9",
        &[
            0x7a2b_310b,
            0xda16_c22a,
            0x6db2_9706,
            0x3b39_0593,
            0x3ba8_b848
        ]
    ),
    clip!(
        "random-b-fields-cabac-422-10",
        &[0xa00e_c54e, 0x03e6_ddc1, 0x5801_314c, 0xb59c_0d31]
    ),
    clip!("random-b-fields-cabac-444-8", &[0xf6d0_464e, 0xab56_3dc6]),
    clip!(
        "video-b-fields-cabac-420-8",
        &[
            0x8e7b_3b28,
            0xf72a_4060,
            0x21c4_434a,
            0x9491_57c2,
            0xc53a_5e64,
            0xffa5_6654,
            0x38dc_5fce
        ]
    ),
    clip!("random-pairs-420-8", &[0x388d_f1ce]),
    clip!(
        "random-p-pairs-422-9",
        &[
            0xc697_fb75,
            0x6293_2972,
            0x3905_d11d,
            0xa42b_fe49,
            0x0545_1521,
            0xe5bf_f675
        ]
    ),
    clip!(
        "random-p-pairs-cabac-420-8",
        &[0xead6_e4ee, 0xbb4a_be0c, 0x6f4b_8fd9, 0xebbb_874a]
    ),
    clip!(
        "random-b-pairs-420-8",
        &[
            0x2dce_1c85,
            0x0021_1afe,
            0x5aa3_27b0,
            0x3833_1e7a,
            0x8ee7_1a0b,
            0xea0d_19ff
        ]
    ),
    clip!(
        "random-b-pairs-cabac-420-8",
        &[
            0x611e_0e97,
            0xd9ed_c108,
            0x1fec_0ea1,
            0x3bae_05c8,
            0x87be_02d6,
            0x6ffb_0e24,
            0x81ca_222a,
            0xab6e_11e5
        ]
    ),
    clip!(
        "random-b-pairs-cabac-444-10-lossless",
        &[0xe10f_5e7d, 0xb1d3_06e6]
    ),
    clip!(
        "video-b-pairs-cabac-420-8-x264",
        &[
            0x2f99_560e,
            0xa524_50c7,
            0xa3de_50e9,
            0x6411_5c86,
            0x5ebc_6665,
            0xf044_721e,
            0x8985_7a26,
            0x4258_7c79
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
    clip!(
        "video-b-cabac-420-8-x264",
        &[
            0xf2e7_6288,
            0x26fc_5f39,
            0xbf65_20f5,
            0x7b91_ea72,
            0x2e07_a499,
            0x24d0_8fe7,
            0x7271_44e7,
            0xf00c_126c,
            0x30aa_bc82,
            0x0e4b_ba4e
        ]
    ),
    clip!(
        "video-b-420-8-x264",
        &[
            0xe0bf_3b37,
            0xb651_2f46,
            0x3d08_03f8,
            0x3662_a012,
            0xba8a_86e0,
            0x276a_5240,
            0xd485_059a,
            0x0824_fcb6,
            0xcc02_f4b1,
            0x264e_9bf3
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
        let mut kinds = Vec::new();
        let mut has_fields = false;
        let mut has_pairs = false;
        for unit in Units::after_start_codes(stream).expect("a stream") {
            let unit = unit.expect("a unit");
            if matches!(unit.kind, Kind::Slice | Kind::IdrSlice) {
                let slice = sets.slice(&unit).expect("a slice");
                let has_contexts = slice.picture.entropy == Entropy::Cabac;
                assert_eq!(has_contexts, name.contains("cabac"), "{name}");
                kinds.push(slice.kind);
                let is_field = slice.structure != Structure::Frame;
                has_fields |= is_field;
                let can_have_pairs = slice.sequence.interlacing == Interlacing::Macroblocks;
                has_pairs |= can_have_pairs && !is_field;
            } else {
                sets.add(&unit).expect("a parameter set");
            }
        }
        assert_eq!(has_pairs, name.contains("pairs"), "{name}");
        let has_two = kinds.contains(&SliceKind::B);
        assert_eq!(has_two, name.contains("-b-"), "{name}");
        let has_one = kinds.contains(&SliceKind::P) && !has_two;
        assert_eq!(has_one, name.contains("-p-"), "{name}");
        let is_mixed = has_pairs && (has_one || has_two) && name.starts_with("random-");
        assert_eq!(has_fields, is_mixed || name.contains("fields"), "{name}");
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
        // The last symbol ends with that bit, so without it the slice may also seem to go on.
        let refused = push(&instead);
        let is_right = matches!(refused, Err(Error::Extra | Error::Short));
        assert!(is_right, "{name}: {refused:?}");
    }
    assert!(count > 3, "{count}");
}
