//! AVIF 1.1.0 §§2 and 5.2. A still uses one coded primary item from the file-level meta box.

use media_av1::{Decoder, FrameKind, Header, Headers, Kind, Setup, Units};
use media_picture::{Color, Layout, Picture, Range, Siting, Turn};

use crate::{Codec, ErrorKind, Refusal, Still};

type Result<T> = std::result::Result<T, &'static str>;

/// A bounded view of the primary AV1 item and its display properties.
struct Primary<'a> {
    /// The coded image.
    data: &'a [u8],

    /// The associated AV1 configuration record.
    config: Setup<'a>,

    /// The coded width and height from ispe.
    size: (u32, u32),

    /// Container color description, if present.
    color: Color,

    /// Clockwise display rotation.
    turn: Turn,

    /// Channel depths from pixi, if present.
    depths: Option<&'a [u8]>,
}

/// A box body and its absolute offset.
#[derive(Clone, Copy)]
struct BoxBody<'a> {
    /// Bytes within this box.
    bytes: &'a [u8],

    /// File offset of the first body byte.
    at: usize,
}

const MALFORMED: &str = "malformed item metadata";
const LAYOUT: &str = "unsupported item layout";
const CONFIG: &str = "AV1 configuration does not match the image";
const DIMENSIONS: &str = "spatial extents do not match the coded frame";
const COLOR: &str = "unsupported image color description";

/// Matches a major or compatible AVIF brand within the initial file type box.
pub(crate) fn signature(start: &[u8]) -> bool {
    let Some(head) = start.get(..8) else {
        return false;
    };
    if &head[4..] != b"ftyp" {
        return false;
    }
    let mut sizes = head;
    let Ok(size) = number(&mut sizes, 4) else {
        return false;
    };
    let (header, size) = if size == 1 {
        let Some(mut large) = start.get(8..) else {
            return false;
        };
        (16, number(&mut large, 8).unwrap_or(0))
    } else {
        (8, size)
    };
    let end = usize::try_from(size).unwrap_or(usize::MAX).min(start.len());
    let Some(brands) = start.get(header..end) else {
        return false;
    };
    let major = brands.first_chunk::<4>();
    let (compatible, _) = brands.get(8..).unwrap_or_default().as_chunks::<4>();
    major
        .into_iter()
        .chain(compatible.iter())
        .any(|brand| brand == b"avif")
}

/// Reads image dimensions and depth without decoding pixels.
pub(crate) fn describe(file: &[u8]) -> std::result::Result<Still, ErrorKind> {
    let info = Primary::read(file).and_then(|item| {
        item.check_stream()?;
        Ok(Still {
            codec: Codec::Av1,
            width: item.size.0,
            height: item.size.1,
            bits: item.config.bits,
            turn: item.turn,
            is_mirrored: false,
            has_alpha: false,
        })
    });
    info.map_err(ErrorKind::Avif)
}

/// Decodes the checked item with the caller's picture memory budget.
pub(crate) fn decode(file: &[u8], most: u64) -> std::result::Result<(Picture, Color), Refusal> {
    let item = Primary::read(file).map_err(Refusal::AvifItem)?;
    let mut decoder = Decoder::new(most);
    for unit in Units::new(item.data) {
        decoder.push(&unit?, None)?;
    }
    decoder.finish();
    let shown = decoder.next_picture().ok_or(Refusal::NoPictures)?;
    if shown.is_damaged || decoder.next_picture().is_some() {
        return Err(Refusal::AvifItem("expected one complete picture"));
    }
    Ok((shown.picture, item.color))
}

impl<'a> Primary<'a> {
    /// Resolves only the primary coded image, with one in-file extent.
    fn read(file: &'a [u8]) -> Result<Self> {
        let top = BoxBody { bytes: file, at: 0 }.children()?;
        if top
            .iter()
            .any(|(code, _)| matches!(code, b"moov" | b"moof"))
        {
            return Err("image sequences are unsupported");
        }
        let meta = required(&top, *b"meta")?.full_children(0)?;
        let mut primary = required(&meta, *b"pitm")?.bytes;
        let (version, flags) = full(&mut primary)?;
        if version > 1 || flags != 0 {
            return Err(MALFORMED);
        }
        let id = number(&mut primary, id_width(version))?;
        if id == 0 || !primary.is_empty() {
            return Err(MALFORMED);
        }
        check_item(required(&meta, *b"iinf")?, id)?;
        if let Some(references) = unique(&meta, *b"iref")? {
            let mut body = references.bytes;
            let (version, flags) = full(&mut body)?;
            if version > 1 || flags != 0 {
                return Err(MALFORMED);
            }
            if references
                .after(body)
                .children()?
                .iter()
                .any(|(code, _)| !matches!(code, b"thmb" | b"cdsc"))
            {
                return Err("auxiliary and derived images are unsupported");
            }
        }

        let (method, offset, length) = extent(required(&meta, *b"iloc")?.bytes, id)?;
        let data = if method == 0 {
            top.iter()
                .filter(|(code, _)| code == b"mdat")
                .find_map(|(_, body)| body.extent(offset.checked_sub(body.at as u64)?, length))
        } else {
            required(&meta, *b"idat")?.extent(offset, length)
        };
        let data = data
            .filter(|data| !data.is_empty())
            .ok_or("item extent is outside its data box")?;

        let properties = required(&meta, *b"iprp")?.children()?;
        let bodies = required(&properties, *b"ipco")?.children()?;
        let mut selected = Vec::new();
        for (_, table) in properties.iter().filter(|(code, _)| code == b"ipma") {
            associate(table.bytes, id, &bodies, &mut selected)?;
        }
        Self::with_properties(data, &selected)
    }

    /// Interprets properties associated with the primary item in association order.
    fn with_properties(data: &'a [u8], properties: &[Entry<'a>]) -> Result<Self> {
        let setup = required(properties, *b"av1C")?.bytes;
        let config = Setup::new(setup).map_err(|_| CONFIG)?;
        let reserved = if config.delay.is_some() { 0xe0 } else { 0xef };
        if setup[3] & reserved != 0
            || config.profile > 2
            || (config.bits != 12 && setup[2] & 0x20 != 0)
        {
            return Err(CONFIG);
        }
        let mut dimensions = required(properties, *b"ispe")?.bytes;
        if full(&mut dimensions)? != (0, 0) {
            return Err(MALFORMED);
        }
        let &[w0, w1, w2, w3, h0, h1, h2, h3] = dimensions else {
            return Err(MALFORMED);
        };
        let size = (
            u32::from_be_bytes([w0, w1, w2, w3]),
            u32::from_be_bytes([h0, h1, h2, h3]),
        );
        if size.0 == 0 || size.1 == 0 {
            return Err(DIMENSIONS);
        }

        let color = match unique(properties, *b"colr")? {
            None => Color::UNKNOWN,
            Some(property) => read_color(property.bytes)?,
        };
        let turn = match unique(properties, *b"irot")?.map(|property| property.bytes) {
            None | Some([0]) => Turn::None,
            Some([1]) => Turn::ThreeQuarters,
            Some([2]) => Turn::Half,
            Some([3]) => Turn::Quarter,
            _ => return Err(MALFORMED),
        };
        if let Some(property) = unique(properties, *b"pasp")? {
            let mut spacing = property.bytes;
            let horizontal = number(&mut spacing, 4)?;
            let vertical = number(&mut spacing, 4)?;
            if horizontal == 0 || horizontal != vertical || !spacing.is_empty() {
                return Err("non-square pixel aspect ratio is unsupported");
            }
        }
        let depths = if let Some(property) = unique(properties, *b"pixi")? {
            let mut bytes = property.bytes;
            if full(&mut bytes)? != (0, 0) || number(&mut bytes, 1)? != bytes.len() as u64 {
                return Err(MALFORMED);
            }
            Some(bytes)
        } else {
            None
        };
        Ok(Self {
            data,
            config,
            size,
            color,
            turn,
            depths,
        })
    }

    /// Checks the item carries one sequence header and one shown keyframe at the declared size.
    fn check_stream(&self) -> Result<()> {
        let mut headers = Headers::new();
        let mut sequence_data = None;
        let mut saw_frame = false;
        for unit in Units::new(self.data) {
            let unit = unit.map_err(|_| CONFIG)?;
            if unit
                .layer
                .is_some_and(|layer| layer.spatial != 0 || layer.temporal != 0)
            {
                return Err("layered images are unsupported");
            }
            if unit.kind == Kind::Sequence && sequence_data.replace(unit.body).is_some() {
                return Err(CONFIG);
            }
            let header = headers.read(&unit).map_err(|_| CONFIG)?;
            if let Some(header) = header {
                let Header::New(frame) = header else {
                    return Err(LAYOUT);
                };
                if saw_frame || !frame.is_shown || frame.kind != FrameKind::Key {
                    return Err(LAYOUT);
                }
                if (frame.size.coded_width, frame.size.height) != self.size {
                    return Err(DIMENSIONS);
                }
                if frame.size.width != frame.size.coded_width {
                    return Err("super-resolution images are unsupported");
                }
                saw_frame = true;
            }
        }
        let sequence = headers.sequence().filter(|_| saw_frame).ok_or(CONFIG)?;
        let setup = &self.config;
        let [point] = sequence.points.as_slice() else {
            return Err("multiple operating points are unsupported");
        };
        let subsampling = match sequence.layout {
            Layout::Gray | Layout::Yuv420 => (true, true),
            Layout::Yuv422 => (true, false),
            Layout::Yuv444 => (false, false),
            _ => return Err(CONFIG),
        };
        let position = match sequence.siting {
            Siting::Left => 1,
            Siting::TopLeft => 2,
            _ => 0,
        };
        let gray = sequence.layout == Layout::Gray;
        if setup.profile != sequence.profile
            || setup.bits != sequence.bits
            || setup.is_gray != gray
            || setup.subsampling != subsampling
            || setup.chroma_sample_position != position
            || setup.level != point.level
            || setup.is_high_tier != point.is_high_tier
            || self.depths.is_some_and(|bits| {
                bits.len() != if gray { 1 } else { 3 } || bits.iter().any(|&bit| bit != setup.bits)
            })
        {
            return Err(CONFIG);
        }
        let mut saw_config_sequence = false;
        for unit in setup.units.clone() {
            let unit = unit.map_err(|_| CONFIG)?;
            match unit.kind {
                Kind::Sequence if !saw_config_sequence && Some(unit.body) == sequence_data => {
                    saw_config_sequence = true;
                }
                Kind::Metadata | Kind::Padding => {}
                _ => return Err(CONFIG),
            }
        }
        let color = self.color.or(sequence.color);
        if color.renderable() != color
            || (!gray && color.matrix == 0 && sequence.layout != Layout::Yuv444)
        {
            return Err(COLOR);
        }
        Ok(())
    }
}

type Entry<'a> = ([u8; 4], BoxBody<'a>);

impl<'a> BoxBody<'a> {
    /// Repositions within the same box after consuming a prefix.
    fn after(self, rest: &'a [u8]) -> Self {
        Self {
            bytes: rest,
            at: self.at + (self.bytes.len() - rest.len()),
        }
    }

    /// Reads a bounded list of immediate children.
    fn children(self) -> Result<Vec<Entry<'a>>> {
        let mut boxes = Vec::new();
        let mut bytes = self.bytes;
        while !bytes.is_empty() {
            if boxes.len() == 4096 {
                return Err("too many boxes");
            }
            let code;
            let mut size = number(&mut bytes, 4)?;
            (code, bytes) = bytes.split_first_chunk().ok_or(MALFORMED)?;
            let mut header = 8;
            if size == 1 {
                size = number(&mut bytes, 8)?;
                header = 16;
            } else if size == 0 {
                if self.at != 0 {
                    return Err(MALFORMED);
                }
                size = bytes.len() as u64 + header;
            }
            let length = size
                .checked_sub(header)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(MALFORMED)?;
            let at = self.after(bytes).at;
            let (body, rest) = bytes.split_at_checked(length).ok_or(MALFORMED)?;
            boxes.push((*code, Self { bytes: body, at }));
            bytes = rest;
        }
        Ok(boxes)
    }

    /// Reads children following a full box header.
    fn full_children(self, expected: u8) -> Result<Vec<Entry<'a>>> {
        let mut body = self.bytes;
        if full(&mut body)? != (expected, 0) {
            return Err(MALFORMED);
        }
        self.after(body).children()
    }

    /// Gets a complete extent relative to this data box.
    fn extent(self, offset: u64, length: u64) -> Option<&'a [u8]> {
        let end = offset.checked_add(length)?;
        self.bytes
            .get(usize::try_from(offset).ok()?..usize::try_from(end).ok()?)
    }
}

fn unique<'a>(boxes: &[Entry<'a>], code: [u8; 4]) -> Result<Option<BoxBody<'a>>> {
    let mut matching = boxes.iter().filter(|(kind, _)| *kind == code);
    let body = matching.next().map(|(_, body)| *body);
    if matching.next().is_some() {
        return Err(MALFORMED);
    }
    Ok(body)
}

fn required<'a>(boxes: &[Entry<'a>], code: [u8; 4]) -> Result<BoxBody<'a>> {
    unique(boxes, code)?.ok_or(MALFORMED)
}

fn number(bytes: &mut &[u8], width: usize) -> Result<u64> {
    let (value, rest) = bytes.split_at_checked(width).ok_or(MALFORMED)?;
    *bytes = rest;
    Ok(value
        .iter()
        .fold(0u64, |n, &byte| (n << 8) | u64::from(byte)))
}

fn full(bytes: &mut &[u8]) -> Result<(u8, u64)> {
    let (&[version, a, b, c], rest) = bytes.split_first_chunk().ok_or(MALFORMED)?;
    *bytes = rest;
    Ok((version, u64::from(u32::from_be_bytes([0, a, b, c]))))
}

fn id_width(version: u8) -> usize {
    if version == 0 { 2 } else { 4 }
}

/// Checks that the primary's item-info record names an unprotected AV1 item.
fn check_item(info: BoxBody<'_>, primary: u64) -> Result<()> {
    let mut bytes = info.bytes;
    let (version, flags) = full(&mut bytes)?;
    if version > 1 || flags != 0 {
        return Err(MALFORMED);
    }
    let count = number(&mut bytes, id_width(version))?;
    let entries = info.after(bytes).children()?;
    if count != entries.len() as u64 {
        return Err(MALFORMED);
    }
    let mut found = false;
    for (code, body) in entries {
        if &code != b"infe" {
            return Err(MALFORMED);
        }
        let mut info = body.bytes;
        let (version, flags) = full(&mut info)?;
        if !(2..=3).contains(&version) {
            return Err(LAYOUT);
        }
        if number(&mut info, id_width(version - 2))? == primary {
            if found || flags != 0 || number(&mut info, 2)? != 0 || !info.starts_with(b"av01") {
                return Err("primary item must be a visible, unprotected AV1 image");
            }
            if !info[4..].contains(&0) {
                return Err(MALFORMED);
            }
            found = true;
        }
    }
    if !found {
        return Err(MALFORMED);
    }
    Ok(())
}

/// Locates one extent of the primary item, either absolute or relative to idat.
fn extent(mut bytes: &[u8], primary: u64) -> Result<(u64, u64, u64)> {
    let (version, flags) = full(&mut bytes)?;
    if version > 2 || flags != 0 {
        return Err(MALFORMED);
    }
    let sizes = usize::try_from(number(&mut bytes, 2)?).map_err(|_| MALFORMED)?;
    let [offset_size, length_size, base_size, index_size] = [
        sizes >> 12,
        (sizes >> 8) & 15,
        (sizes >> 4) & 15,
        sizes & 15,
    ];
    if [offset_size, length_size, base_size, index_size]
        .iter()
        .any(|&width| width > 8)
        || (version == 0 && index_size != 0)
    {
        return Err(MALFORMED);
    }
    let width = id_width(u8::from(version == 2));
    let count = number(&mut bytes, width)?;
    if count > 4096 {
        return Err("too many item locations");
    }
    let mut found = None;
    for _ in 0..count {
        let id = number(&mut bytes, width)?;
        let method = if version == 0 {
            0
        } else {
            number(&mut bytes, 2)?
        };
        let reference = number(&mut bytes, 2)?;
        let base = number(&mut bytes, base_size)?;
        let extents = number(&mut bytes, 2)?;
        if id == primary {
            if found.is_some() || method > 1 || reference != 0 || extents != 1 || index_size != 0 {
                return Err(LAYOUT);
            }
            let offset = base
                .checked_add(number(&mut bytes, offset_size)?)
                .ok_or(MALFORMED)?;
            found = Some((method, offset, number(&mut bytes, length_size)?));
        } else {
            let skip = usize::try_from(extents).map_err(|_| MALFORMED)?
                * (index_size + offset_size + length_size);
            bytes = bytes.get(skip..).ok_or(MALFORMED)?;
        }
    }
    if !bytes.is_empty() {
        return Err(MALFORMED);
    }
    found.ok_or(MALFORMED)
}

/// Resolves the primary item's one-based property indices, respecting essential flags.
fn associate<'a>(
    mut bytes: &[u8],
    primary: u64,
    properties: &[Entry<'a>],
    selected: &mut Vec<Entry<'a>>,
) -> Result<()> {
    let (version, flags) = full(&mut bytes)?;
    if version > 1 || flags > 1 {
        return Err(MALFORMED);
    }
    let count = number(&mut bytes, 4)?;
    if count > 4096 {
        return Err("too many property associations");
    }
    let width = if flags == 0 { 1 } else { 2 };
    let essential = 1 << (width * 8 - 1);
    for _ in 0..count {
        let item = number(&mut bytes, id_width(version))?;
        let count = number(&mut bytes, 1)?;
        for _ in 0..count {
            let association = number(&mut bytes, width)?;
            let index = association & (essential - 1);
            if item != primary || index == 0 && association == 0 {
                continue;
            }
            let slot =
                usize::try_from(index.checked_sub(1).ok_or(MALFORMED)?).map_err(|_| MALFORMED)?;
            let &(code, property) = properties.get(slot).ok_or(MALFORMED)?;
            match &code {
                b"av1C" | b"ispe" | b"pixi" | b"colr" | b"irot" | b"pasp" => {
                    if selected.iter().any(|(existing, _)| *existing == code) {
                        return Err(MALFORMED);
                    }
                    selected.push((code, property));
                }
                b"clap" | b"imir" | b"lsel" | b"a1lx" | b"a1op" | b"auxC" | b"rloc" | b"prem" => {
                    return Err("unsupported image transformation, layering or auxiliary property");
                }
                _ if association & essential != 0 => {
                    return Err("unknown essential image property");
                }
                _ => {}
            }
        }
    }
    if !bytes.is_empty() {
        return Err(MALFORMED);
    }
    Ok(())
}

fn read_color(mut bytes: &[u8]) -> Result<Color> {
    bytes = bytes.strip_prefix(b"nclx").ok_or(COLOR)?;
    let mut component = || u8::try_from(number(&mut bytes, 2)?).map_err(|_| COLOR);
    let primaries = component()?;
    let transfer = component()?;
    let matrix = component()?;
    let range = match bytes {
        [0] => Range::Limited,
        [128] => Range::Full,
        _ => return Err(COLOR),
    };
    Ok(Color {
        primaries,
        transfer,
        matrix,
        range,
    })
}
