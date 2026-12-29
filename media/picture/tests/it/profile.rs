//! Color profiles, made byte by byte as ICC.1:2022 says.

use media_picture::{Color, Range};
use proptest::prelude::*;

/// The red, green and blue of sRGB as X, Y and Z under the white of profiles. These and the following are published
/// numbers, not computed here.
const SRGB: [[f64; 3]; 3] = [
    [0.4361, 0.2225, 0.0139],
    [0.3851, 0.7169, 0.0971],
    [0.1431, 0.0606, 0.7142],
];

/// Those of Display P3.
const P3: [[f64; 3]; 3] = [
    [0.5151, 0.2412, -0.0010],
    [0.2920, 0.6923, 0.0419],
    [0.1571, 0.0666, 0.7841],
];

/// Those of SMPTE-C.
const SMPTE_C: [[f64; 3]; 3] = [
    [0.4163, 0.2217, 0.0137],
    [0.3931, 0.7033, 0.0914],
    [0.1547, 0.0750, 0.7202],
];

/// Those of Adobe RGB, which has no number.
const ADOBE: [[f64; 3]; 3] = [
    [0.6098, 0.3111, 0.0195],
    [0.2052, 0.6257, 0.0609],
    [0.1492, 0.0632, 0.7448],
];

/// The parameters of the curve of sRGB, as most profiles have them.
const SCREEN: [f64; 5] = [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45];

/// A tag with its data.
type Tag = ([u8; 4], Vec<u8>);

/// Numbers with 16 bits after the point.
fn fixed(numbers: &[f64]) -> Vec<u8> {
    let bytes = numbers.iter().flat_map(|number| {
        #[expect(clippy::cast_possible_truncation, reason = "they are small")]
        let number = (number * 65536.0).round() as i32;
        number.to_be_bytes()
    });
    bytes.collect()
}

/// Data of a type.
fn data(kind: [u8; 4], content: &[u8]) -> Vec<u8> {
    [&kind[..], &[0; 4], content].concat()
}

/// A curve by the function with this number.
fn function(number: u8, parameters: &[f64]) -> Vec<u8> {
    let content = [&[0, number, 0, 0][..], &fixed(parameters)].concat();
    data(*b"para", &content)
}

/// A curve with these entries.
fn table(entries: &[u16]) -> Vec<u8> {
    let mut content = u32::try_from(entries.len())
        .expect("small")
        .to_be_bytes()
        .to_vec();
    content.extend(entries.iter().flat_map(|entry| entry.to_be_bytes()));
    data(*b"curv", &content)
}

/// So many entries of the curve of sRGB.
fn screen(count: u16) -> Vec<u8> {
    sampled(count, |value| {
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
}

/// So many entries of a curve.
fn sampled(count: u16, light: impl Fn(f64) -> f64) -> Vec<u8> {
    let entries = (0..count).map(|entry| {
        let light = light(f64::from(entry) / f64::from(count - 1));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "from 0 to 65535"
        )]
        let entry = (light * 65535.0).round() as u16;
        entry
    });
    table(&entries.collect::<Vec<_>>())
}

/// A profile for these kinds of colors, with these tags.
fn profile(colors: [u8; 4], related: [u8; 4], tags: &[Tag]) -> Vec<u8> {
    let mut header = vec![0; 128];
    header[8] = 4;
    header[12..16].copy_from_slice(b"mntr");
    header[16..20].copy_from_slice(&colors);
    header[20..24].copy_from_slice(&related);
    header[36..40].copy_from_slice(b"acsp");
    let number = |number: usize| u32::try_from(number).expect("small").to_be_bytes();
    let mut table = number(tags.len()).to_vec();
    let mut content = Vec::new();
    for (tag, data) in tags {
        table.extend(tag);
        table.extend(number(128 + 4 + 12 * tags.len() + content.len()));
        table.extend(number(data.len()));
        content.extend(data);
        content.resize(content.len().next_multiple_of(4), 0);
    }
    let mut profile = [header, table, content].concat();
    let size = number(profile.len());
    profile[..4].copy_from_slice(&size);
    profile
}

/// The tags for these primaries and the same curve for each.
fn tags(primaries: [[f64; 3]; 3], curve: &[u8]) -> Vec<Tag> {
    let colors = [*b"rXYZ", *b"gXYZ", *b"bXYZ"].into_iter().zip(primaries);
    let colors = colors.map(|(tag, color)| (tag, data(*b"XYZ ", &fixed(&color))));
    let curves = [*b"rTRC", *b"gTRC", *b"bTRC"].map(|tag| (tag, curve.to_vec()));
    colors.chain(curves).collect()
}

/// What such a profile for red, green and blue means.
fn meaning(tags: &[Tag]) -> (u8, u8) {
    let color = Color::of_profile(&profile(*b"RGB ", *b"XYZ ", tags));
    // These are never known.
    assert_eq!(
        (color.matrix, color.range),
        (Color::UNSPECIFIED, Range::Unspecified)
    );
    (color.primaries, color.transfer)
}

#[test]
fn known_primaries() {
    let bt2020 = [
        [0.6735, 0.2790, -0.0019],
        [0.1657, 0.6753, 0.0300],
        [0.1250, 0.0456, 0.7968],
    ];
    for (primaries, number) in [
        (SRGB, 1),
        (P3, 12),
        (SMPTE_C, 6),
        (bt2020, 9),
        (ADOBE, Color::UNSPECIFIED),
    ] {
        assert_eq!(meaning(&tags(primaries, &screen(1024))), (number, 13));
    }
    // Any of the nine numbers can make them others, but the last digits differ between programs.
    for index in 0..9 {
        for (error, number) in [(0.0005, 1), (-0.0005, 1), (0.0025, 2), (-0.0025, 2)] {
            let mut primaries = SRGB;
            primaries[index / 3][index % 3] += error;
            assert_eq!(
                meaning(&tags(primaries, &screen(1024))),
                (number, 13),
                "{index}"
            );
        }
    }
}

#[test]
fn known_curves() {
    let [power, factor, offset, slope, start] = SCREEN;
    let unknown = Color::UNSPECIFIED;
    let curves = [
        (screen(1024), 13),
        (screen(4096), 13),
        (screen(256), 13),
        // As small as the smallest ones that programs write.
        (screen(26), 13),
        (screen(12), unknown),
        (function(3, &SCREEN), 13),
        (
            function(4, &[power, factor, offset, slope, start, 0.0, 0.0]),
            13,
        ),
        // Not the same without the straight line at the start.
        (function(1, &[power, factor, offset]), unknown),
        // A power, in all the ways that there are to write it.
        (function(0, &[2.2]), 4),
        (function(1, &[2.2, 1.0, 0.0]), 4),
        (function(2, &[2.2, 1.0, 0.0, 0.0]), 4),
        // The power starts a bit later here. Nothing is the power of a number below 0.
        (function(1, &[2.2, 1.0, -0.002]), 4),
        // The darkest values have less light than the entries of a table can say.
        (sampled(256, |value| value.powf(2.2)), 4),
        (sampled(4096, |value| value.powf(2.2)), 4),
        // Wrong only there: by 3 of 65535.
        (
            sampled(256, |value| value.powf(2.2).max(3.0 / 65535.0)),
            unknown,
        ),
        (function(3, &[2.2, 1.0, 0.0, 0.0, 0.0]), 4),
        (function(4, &[2.2, 1.0, 0.0, 5.0, 0.0, 0.0, 5.0]), 4),
        // As Adobe RGB has it: 2 and 51/256.
        (table(&[563]), 4),
        (function(0, &[2.8]), 5),
        (function(0, &[1.0]), 8),
        (table(&[]), 8),
        (table(&[256]), 8),
        (table(&[0, 65535]), 8),
        // As other computers and ProPhoto RGB have it.
        (function(0, &[1.8]), unknown),
        (table(&[461]), unknown),
        // Backwards, and all the same.
        (table(&[65535, 0]), unknown),
        (table(&[0; 9]), unknown),
        // Each of the parameters counts.
        (function(1, &[2.2, 1.1, 0.0]), unknown),
        (function(1, &[2.2, 1.0, 0.1]), unknown),
        (function(2, &[2.2, 1.0, 0.0, 0.1]), unknown),
        // What is added also counts for black, where there is no power.
        (function(2, &[2.2, 1.004, -0.004, 2.0 / 65536.0]), unknown),
        (function(3, &[2.2, 1.0, 0.0, 0.0, 0.3]), unknown),
        (
            function(4, &[power, factor, offset, slope, start, 0.1, 0.0]),
            unknown,
        ),
        (
            function(4, &[power, factor, offset, slope, start, 0.0, 0.1]),
            unknown,
        ),
        (
            function(4, &[power, factor, offset, 1.0, start, 0.0, 0.0]),
            unknown,
        ),
        // No numbers at all.
        (function(1, &[2.2, 0.0, 0.0]), unknown),
        (function(5, &[2.2; 9]), unknown),
        (function(3, &SCREEN[..4]), unknown),
        (data(*b"sf32", &fixed(&[2.2])), unknown),
    ];
    for (curve, number) in curves {
        assert_eq!(meaning(&tags(SRGB, &curve)), (1, number), "{curve:?}");
        // Gray has no primaries.
        let gray = profile(*b"GRAY", *b"XYZ ", &[(*b"kTRC", curve)]);
        let color = Color::of_profile(&gray);
        assert_eq!((color.primaries, color.transfer), (unknown, number));
    }

    // All three have to be the same.
    for index in 3..6 {
        let mut tags = tags(SRGB, &screen(1024));
        tags[index].1 = function(0, &[2.2]);
        assert_eq!(meaning(&tags), (1, unknown));
    }
}

/// The numbers in a profile for HDR count more than what comes close to them.
#[test]
fn numbers_in_a_profile() {
    let numbers = |numbers: &[u8]| {
        let mut tags = tags(P3, &screen(1024));
        tags.push((*b"cicp", data(*b"cicp", numbers)));
        meaning(&tags)
    };
    assert_eq!(numbers(&[9, 16, 0, 1]), (9, 16));
    assert_eq!(numbers(&[2, 18, 0, 1]), (12, 18));
    assert_eq!(numbers(&[9, 2, 0, 1]), (9, 13));
    assert_eq!(numbers(&[9]), (12, 13));
    // One that no picture here can be shown with, but that means something.
    assert_eq!(numbers(&[22, 17, 0, 1]), (22, 17));
    for reserved in [0, 3, 23, 255] {
        assert_eq!(numbers(&[reserved, 13, 0, 1]), (12, 13));
    }
    for reserved in [0, 3, 19, 255] {
        assert_eq!(numbers(&[1, reserved, 0, 1]), (1, 13));
    }

    // Only these can have them.
    let tag = (*b"cicp", data(*b"cicp", &[9, 16, 0, 1]));
    for (colors, primaries) in [
        (b"RGB ", 9),
        (b"YCbr", 9),
        (b"XYZ ", 9),
        (b"GRAY", 2),
        (b"CMYK", 2),
        (b"Lab ", 2),
    ] {
        let profile = profile(*colors, *b"XYZ ", std::slice::from_ref(&tag));
        assert_eq!(Color::of_profile(&profile).primaries, primaries);
    }
}

#[test]
fn what_is_missing_or_something_else() {
    let all = tags(SRGB, &screen(1024));
    let unknown = Color::UNSPECIFIED;
    assert_eq!(meaning(&all), (1, 13));
    for index in 0..6 {
        let mut tags = all.clone();
        tags.remove(index);
        let expected = if index < 3 {
            (unknown, 13)
        } else {
            (1, unknown)
        };
        assert_eq!(meaning(&tags), expected);
    }
    let whole = profile(*b"RGB ", *b"XYZ ", &all);
    for (colors, related) in [
        (*b"RGB ", *b"Lab "),
        (*b"CMYK", *b"XYZ "),
        (*b"GRAY", *b"Lab "),
        (*b"GRAY", *b"XYZ "),
    ] {
        assert_eq!(
            Color::of_profile(&profile(colors, related, &all)),
            Color::UNKNOWN
        );
    }
    // It has to say that it is a profile, and to have as many tags as it says.
    for place in [36, 39, 128, 129] {
        let mut wrong = whole.clone();
        wrong[place] ^= 1;
        assert_eq!(Color::of_profile(&wrong), Color::UNKNOWN);
    }
    // What is missing at the end is part of the last curve, or its last two tags as well.
    let end = whole.len();
    assert_eq!(Color::of_profile(&whole[..end - 1]).primaries, 1);
    assert_eq!(Color::of_profile(&whole[..end - 1]).transfer, unknown);
    assert_eq!(Color::of_profile(b""), Color::UNKNOWN);
}

proptest! {
    /// Any changes, and an end anywhere.
    #[test]
    fn damaged_profiles(
        kind in 0..2_usize,
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..9),
        end in any::<prop::sample::Index>(),
        is_cut: bool,
    ) {
        let curve = [screen(20), function(4, &[1.0; 7])][kind].clone();
        let mut tags = tags(SRGB, &curve);
        tags.push((*b"cicp", data(*b"cicp", &[1; 4])));
        let mut bytes = profile(*b"RGB ", *b"XYZ ", &tags);
        for (place, byte) in changes {
            let place = place.index(bytes.len());
            bytes[place] = byte;
        }
        let end = if is_cut { end.index(bytes.len()) } else { bytes.len() };
        let color = Color::of_profile(&bytes[..end]);
        prop_assert_eq!(color.range, Range::Unspecified);
    }
}
