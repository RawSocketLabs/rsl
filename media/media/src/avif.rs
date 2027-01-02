//! AVIF 1.1.0 §§2 and 5.2. A still uses one coded primary item from the file-level meta box.

use media_av1::{Decoder, FrameKind, Header, Headers, Kind, Setup, Units};
use media_picture::{Color, Layout, Picture, Siting, Turn};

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

const CONFIG: &str = "AV1 configuration does not match the image";
const DIMENSIONS: &str = "spatial extents do not match the coded frame";
const COLOR: &str = "unsupported image color description";
const LAYOUT: &str = "unsupported item layout";

pub(crate) fn signature(start: &[u8]) -> bool {
    crate::image_item::signature(start, |brand| brand == b"avif")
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
    fn read(file: &'a [u8]) -> Result<Self> {
        let item = crate::image_item::Primary::read(file, *b"av01", *b"av1C")?;
        let setup = item.config;
        let config = Setup::new(setup).map_err(|_| CONFIG)?;
        let reserved = if config.delay.is_some() { 0xe0 } else { 0xef };
        if setup[3] & reserved != 0
            || config.profile > 2
            || (config.bits != 12 && setup[2] & 0x20 != 0)
        {
            return Err(CONFIG);
        }
        Ok(Self {
            data: item.data,
            config,
            size: item.size,
            color: item.color,
            turn: item.turn,
            depths: item.depths,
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
