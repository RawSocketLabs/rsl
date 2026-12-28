//! Pictures of whole streams, which have to be the same as those of `FFmpeg`.

use media_h264::{Decoder, Sets, Shown, Units};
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
pub(crate) const ALL: [Clip; 10] = [
    clip!("random-gray-8", &[0xe0ed_101b, 0x527c_865b, 0x4814_a048]),
    clip!("random-420-8", &[0xc012_c562, 0x3e4c_7162]),
    clip!("random-420-8-lossless", &[0x30c0_59a5, 0xe2c1_8abf]),
    clip!("random-420-10", &[0x051d_94ab, 0xf0f7_8b35, 0x033c_292d]),
    clip!("random-422-8", &[0xe9f2_4f62, 0x7fde_4a6e]),
    clip!("random-444-8", &[0xcf5e_268c]),
    clip!("random-444-8-lossless", &[0xdda0_9081]),
    clip!("random-444-9", &[0x7b70_0f44, 0x9ddf_dce0, 0x60fa_a4da]),
    clip!("video-420-8", &[0xb93e_418e, 0xd774_3948]),
    clip!("video-444-10", &[0xfc97_5d74, 0xcbaa_94f3]),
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
