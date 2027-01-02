//! HEVC still items (ISO/IEC 23008-12:2022) with a decoder configuration
//! record from ISO/IEC 14496-15:2024.

use media_h265::{Decoder, Kind, Sets, Setup, SizeLen, Units};
use media_picture::{Color, Edges, Layout, Picture};

use crate::image_item::Primary;
use crate::{Codec, ErrorKind, Refusal, Still};

const CONFIG: &str = "invalid or unsupported HEVC image configuration";
const PICTURE: &str = "expected one independently coded output picture";
const DIMENSIONS: &str = "spatial extents do not match the HEVC picture";

pub(crate) fn signature(start: &[u8]) -> bool {
    crate::image_item::signature(start, |brand| matches!(brand, b"heic" | b"heix"))
}

pub(crate) fn describe(file: &[u8]) -> Result<Still, ErrorKind> {
    read(file).map(|(still, ..)| still).map_err(ErrorKind::Heic)
}

pub(crate) fn decode(file: &[u8], most: u64) -> Result<(Picture, Color), Refusal> {
    let (still, item, sets, width) = read(file).map_err(Refusal::HeicItem)?;
    let mut decoder = Decoder::new(sets, most);
    for unit in Units::sized(item.data, width) {
        decoder.push(&unit?, None)?;
    }
    decoder.finish()?;
    let shown = decoder.next_picture().ok_or(Refusal::NoPictures)?;
    let format = shown.picture.format();
    if (format.width, format.height) != (still.width, still.height)
        || decoder.next_picture().is_some()
    {
        return Err(Refusal::HeicItem(PICTURE));
    }
    Ok((shown.picture, item.color))
}

fn read(file: &[u8]) -> Result<(Still, Primary<'_>, Sets, SizeLen), &'static str> {
    let item = Primary::read(file, *b"hvc1", *b"hvcC")?;
    let config = Setup::new(item.config).map_err(|_| CONFIG)?;
    let header = item.config;
    if !config.extra.is_empty()
        || config.size_len == SizeLen::Three
        || header[13] & 0xf0 != 0xf0
        || header[15] & 0xfc != 0xfc
        || header[16] & 0xfc != 0xfc
        || header[17] & 0xf8 != 0xf8
        || header[18] & 0xf8 != 0xf8
    {
        return Err(CONFIG);
    }

    let mut kinds = 0;
    for array in &config.arrays {
        let kind = match array.kind {
            Kind::VideoSet => 1,
            Kind::SequenceSet => 2,
            Kind::PictureSet => 4,
            Kind::PrefixSei => 8,
            Kind::SuffixSei => 16,
            _ => return Err(CONFIG),
        };
        if kinds & kind != 0
            || header[array.offset] & 0x40 != 0
            || (kind < 8 && (!array.complete || array.count != 1))
        {
            return Err(CONFIG);
        }
        kinds |= kind;
        if !array
            .units()
            .all(|unit| unit.is_ok_and(|unit| unit.layer == 0 && unit.temporal == 0))
        {
            return Err(CONFIG);
        }
    }
    if kinds & 7 != 7 {
        return Err(CONFIG);
    }

    let sets = Sets::from_setup(&config).map_err(|_| CONFIG)?;
    let pps = sets.pictures().next().ok_or(CONFIG)?;
    let sequence = sets.resolve(pps.id).map_err(|_| CONFIG)?.sequence;
    let format = sequence.format().ok_or(DIMENSIONS)?;
    if item.size != (format.width, format.height) {
        return Err(DIMENSIONS);
    }
    let chroma = match format.layout {
        Layout::Gray => 0,
        Layout::Yuv420 => 1,
        Layout::Yuv422 => 2,
        Layout::Yuv444 => 3,
        _ => return Err(CONFIG),
    };
    let luma_bits = sequence.luma_bits;
    let chroma_bits = sequence.chroma_bits;
    let depths = [luma_bits, chroma_bits, chroma_bits];

    // ISO/IEC 14496-15:2024 §8.3.2.1.3 permits zero (unknown).
    // A stated count cannot exceed the active SPS limit.
    let temporal_layers = (header[21] >> 3) & 7;
    if usize::from(temporal_layers) > sequence.ordering.len()
        || config.profile != sequence.profile
        || header[16] & 3 != chroma
        || (header[17] & 7) + 8 != luma_bits
        || (header[18] & 7) + 8 != chroma_bits
        || item
            .depths
            .is_some_and(|bits| bits != &depths[..if chroma == 0 { 1 } else { 3 }])
    {
        return Err(CONFIG);
    }
    if sequence.usability.is_some_and(|vui| {
        vui.field_sequence
            || vui.display.is_some_and(|edges| edges != Edges::default())
            || vui.aspect_ratio.is_some_and(|(x, y)| x != y)
    }) {
        return Err("unsupported HEVC display geometry");
    }
    let color = item.color.or(format.color);
    if color.renderable() != color || (color.matrix == 0 && matches!(chroma, 1 | 2)) {
        return Err("unsupported image color description");
    }

    check_picture(&item, &sets, config.size_len)?;
    let still = Still {
        codec: Codec::H265,
        width: format.width,
        height: format.height,
        bits: luma_bits,
        turn: item.turn,
        is_mirrored: false,
        has_alpha: false,
    };
    Ok((still, item, sets, config.size_len))
}

/// Parameter sets stay in hvcC. The payload must contain a single base-layer IRAP picture.
fn check_picture(item: &Primary<'_>, sets: &Sets, width: SizeLen) -> Result<(), &'static str> {
    let mut picture = None;
    for unit in Units::sized(item.data, width) {
        let unit = unit.map_err(|_| PICTURE)?;
        if unit.layer != 0 || unit.temporal != 0 {
            return Err(PICTURE);
        }
        match unit.kind {
            Kind::Slice(kind @ 16..=21) => {
                match sets.first_slice_output(&unit).map_err(|_| PICTURE)? {
                    Some(true) if picture.is_none() => picture = Some(kind),
                    None if picture == Some(kind) => {}
                    _ => return Err(PICTURE),
                }
            }
            Kind::PrefixSei if picture.is_none() => {}
            Kind::SuffixSei if picture.is_some() => {}
            _ => return Err(PICTURE),
        }
    }
    picture.map(|_| ()).ok_or(PICTURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_respects_the_picture_budget() {
        let file = include_bytes!("../tests/clips/heic-primary-ramp.heic");
        assert!(matches!(
            decode(file, 1),
            Err(Refusal::H265(media_h265::Error::Limit(_)))
        ));
    }
}
