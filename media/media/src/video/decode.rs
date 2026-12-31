//! Feed complete access units and drain pictures in display order.
//! Packet numbers travel through decoder reordering in the timestamp field.

use media_av1 as av1;
use media_h264 as avc;
use media_h265 as hevc;
use media_picture::Picture;
use media_vp9 as vp9;

use crate::{Codec, Refusal, Setup};

/// Storage limit for one decoder, and for the pictures released at once.
pub(super) const MOST: u64 = 1 << 30;

/// The packet which supplied a display picture, including repeat displays.
pub(super) struct Shown {
    /// Position in decoding order.
    pub(super) packet: usize,

    /// The decoder's visible picture.
    pub(super) picture: Picture,

    /// Pixel aspect ratio before any container override.
    pub(super) pixels: Option<(u64, u64)>,
}

/// Pictures released while processing one packet, including any waiting
/// in a reorder buffer when a new sequence begins.
#[derive(Default)]
pub(super) struct Ready {
    pictures: Vec<Shown>,
    bytes: u64,
}

impl Ready {
    fn add(
        &mut self,
        time: Option<i64>,
        picture: Picture,
        pixels: Option<(u64, u64)>,
    ) -> Result<(), Refusal> {
        let packet = time
            .and_then(|t| usize::try_from(t).ok())
            .ok_or(Refusal::DamagedVideo)?;
        let bytes = picture.sample_bytes();

        // At most 16 older pictures plus the picture of this access unit.
        if self.pictures.len() >= 17 || bytes > MOST - self.bytes {
            return Err(Refusal::TooManyFrames);
        }
        self.bytes += bytes;
        self.pictures.push(Shown {
            packet,
            picture,
            pixels,
        });
        Ok(())
    }

    pub(super) fn drain(&mut self) -> impl Iterator<Item = Shown> {
        self.bytes = 0;
        self.pictures.drain(..)
    }

    fn avc(&mut self, state: &mut Avc) -> Result<(), Refusal> {
        while let Some(shown) = state.decoder.next_picture() {
            if shown.is_damaged {
                return Err(Refusal::DamagedVideo);
            }
            self.add(shown.time, shown.picture, state.pixels)?;
        }
        Ok(())
    }

    fn hevc(&mut self, decoder: &mut hevc::Decoder) -> Result<(), Refusal> {
        while let Some(shown) = decoder.next_picture() {
            let info = shown.usability;
            if info.is_some_and(|v| {
                v.field_sequence
                    || v.display
                        .is_some_and(|e| e != media_picture::Edges::default())
            }) {
                return Err(Refusal::VideoDisplay);
            }
            let pixels = info
                .and_then(|v| v.aspect_ratio)
                .map(|(w, h)| (w.into(), h.into()));
            self.add(shown.time, shown.picture, pixels)?;
        }
        Ok(())
    }

    fn av1(&mut self, decoder: &mut av1::Decoder) -> Result<(), Refusal> {
        while let Some(shown) = decoder.next_picture() {
            if shown.is_damaged {
                return Err(Refusal::DamagedVideo);
            }
            let size = shown.size;
            let pixels = (
                u64::from(size.render_width) * u64::from(size.height),
                u64::from(size.render_height) * u64::from(size.width),
            );
            self.add(shown.time, shown.picture, Some(pixels))?;
        }
        Ok(())
    }
}

/// A decoder with one active sample description.
pub(super) enum Decoding {
    Avc(Box<Avc>),
    Hevc(Box<hevc::Decoder>, hevc::SizeLen),
    Av1(Box<av1::Decoder>),
    Vp9(Box<vp9::Decoder>),
}

/// The output pictures have to agree on interlacing and pixel shape.
pub(super) struct Avc {
    decoder: avc::Decoder,
    sets: avc::Sets,
    size: avc::SizeLen,

    /// The first picture's aspect ratio, once known.
    pixels: Option<(u64, u64)>,
}

impl Avc {
    fn packet(&mut self, bytes: &[u8], time: Option<i64>, out: &mut Ready) -> Result<(), Refusal> {
        for unit in avc::Units::sized(bytes, self.size) {
            let unit = unit?;
            self.sets.add(&unit)?;
            if matches!(unit.kind, avc::Kind::Slice | avc::Kind::IdrSlice) {
                let sequence = self.sets.slice(&unit)?.sequence;
                let pixels = sequence
                    .usability
                    .as_ref()
                    .and_then(|v| v.aspect)
                    .map_or((1, 1), |(x, y)| (x.into(), y.into()));
                if sequence.interlacing != avc::Interlacing::None
                    || self.pixels.is_some_and(|before| before != pixels)
                {
                    return Err(Refusal::VideoDisplay);
                }
                self.pixels = Some(pixels);
            }
            self.decoder.push(&unit, time)?;
            out.avc(self)?;
        }
        Ok(())
    }
}

impl Decoding {
    pub(super) fn new(description: &Setup, setup: Option<&[u8]>) -> Result<Self, Refusal> {
        let invalid = || Refusal::Setup(description.stored_name.clone());
        Ok(match description.codec {
            Codec::H264 => {
                let setup = avc::Setup::new(setup.ok_or_else(invalid)?)?;
                let mut sets = avc::Sets::new();
                for unit in setup.sets {
                    sets.add(&unit)?;
                }
                let decoder = avc::Decoder::new(sets.clone(), MOST);
                Self::Avc(Box::new(Avc {
                    decoder,
                    sets,
                    size: setup.size_len,
                    pixels: None,
                }))
            }
            Codec::H265 if !matches!(description.stored_name.as_str(), "dvhe" | "dvh1") => {
                let setup = hevc::Setup::new(setup.ok_or_else(invalid)?)?;
                let sets = hevc::Sets::from_setup(&setup)?;
                Self::Hevc(Box::new(hevc::Decoder::new(sets, MOST)), setup.size_len)
            }
            Codec::Av1 => {
                let mut decoder = av1::Decoder::new(MOST);
                if let Some(bytes) = setup {
                    for unit in av1::Setup::new(bytes)?.units {
                        let unit = unit?;
                        match unit.kind {
                            av1::Kind::Delimiter
                                if unit.body.is_empty()
                                    || unit.body.split_first().is_some_and(|(&first, tail)| {
                                        first == 0x80 && tail.iter().all(|&v| v == 0)
                                    }) => {}
                            av1::Kind::Sequence
                            | av1::Kind::Metadata
                            | av1::Kind::Padding
                            | av1::Kind::Other(_) => decoder.push(&unit, None)?,
                            _ => return Err(invalid()),
                        }
                    }
                }
                Self::Av1(Box::new(decoder))
            }
            Codec::Vp9 => Self::Vp9(Box::new(vp9::Decoder::new(MOST))),
            _ => return Err(Refusal::Undecoded(description.stored_name.clone())),
        })
    }

    pub(super) fn packet(
        &mut self,
        packet: usize,
        bytes: &[u8],
        out: &mut Ready,
    ) -> Result<(), Refusal> {
        let time = Some(i64::try_from(packet).map_err(|_| Refusal::TooManyFrames)?);
        match self {
            Self::Avc(state) => state.packet(bytes, time, out)?,
            Self::Hevc(decoder, size) => {
                for unit in hevc::Units::sized(bytes, *size) {
                    decoder.push(&unit?, time)?;
                    out.hevc(decoder)?;
                }
            }
            Self::Av1(decoder) => {
                // Each packet is a temporal unit, even without a stored delimiter.
                let mut layers = crate::av1::Layers::default();
                for unit in av1::Units::new(bytes).chain([Ok(av1::Unit::DELIMITER)]) {
                    let unit = unit?;
                    layers.skipped(decoder.headers(), &unit)?;
                    decoder.push(&unit, time)?;
                    out.av1(decoder)?;
                }
                if layers.incomplete() {
                    return Err(Refusal::DamagedVideo);
                }
            }
            Self::Vp9(decoder) => {
                // Keep the highest displayed layer but decode the whole superframe,
                // including hidden references following the display.
                let mut last = None;
                for frame in vp9::Frames::new(bytes)? {
                    if let Some(shown) = decoder.decode(frame)? {
                        last = Some(shown);
                    }
                }
                if let Some(shown) = last {
                    let image = shown.image;
                    let pixels = (
                        u64::from(image.render_width) * u64::from(image.format.height),
                        u64::from(image.render_height) * u64::from(image.format.width),
                    );
                    out.add(time, shown.picture, Some(pixels))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, out: &mut Ready) -> Result<(), Refusal> {
        match self {
            Self::Avc(state) => {
                state.decoder.finish();
                out.avc(state)?;
            }
            Self::Hevc(decoder, _) => {
                decoder.finish()?;
                out.hevc(decoder)?;
            }
            Self::Av1(decoder) => {
                decoder.finish();
                out.av1(decoder)?;
            }
            Self::Vp9(_) => {}
        }
        Ok(())
    }
}
