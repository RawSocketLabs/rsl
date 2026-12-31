//! One H.265 access unit per sample, with output delayed by picture reordering.

use media_h265::{Decoder, Error, Kind, Sets, Setup, Shown, SizeLen, Units};

use super::Decoded;
use crate::{Codec, Refusal};

/// A new sample description supplies its own parameter sets and unit lengths.
pub(in crate::thumbnail) struct Decoding {
    /// Active parameter sets, prediction state and delayed pictures.
    decoder: Decoder,

    /// The current sample description, if any.
    setup: Option<u32>,

    /// Width of each unit length in a sample.
    size_len: SizeLen,
}

impl Decoding {
    pub(super) fn new() -> Self {
        Self {
            decoder: Decoder::new(Sets::new(), super::MOST),
            setup: None,
            size_len: SizeLen::Four,
        }
    }

    pub(super) fn set_up(&mut self, number: u32, bytes: Option<&[u8]>) -> Result<(), Refusal> {
        if self.setup == Some(number) {
            return Ok(());
        }
        let bytes = bytes.ok_or_else(|| Refusal::Setup(Codec::H265.to_string()))?;
        let setup = Setup::new(bytes)?;
        self.decoder = Decoder::new(Sets::from_setup(&setup)?, super::MOST);
        self.setup = Some(number);
        self.size_len = setup.size_len;
        Ok(())
    }

    /// Only a first slice of a random access picture can start prediction.
    /// Parameter set resolution is deferred until earlier replacements have
    /// been replayed, even when the sample description appeared complete.
    pub(super) fn is_dependent(&self, packet: &[u8]) -> bool {
        for unit in Units::sized(packet, self.size_len).map_while(Result::ok) {
            if let Kind::Slice(number) = unit.kind {
                return !(16..=21).contains(&number)
                    || unit.bytes.get(2).is_none_or(|&byte| byte < 128);
            }
        }
        true
    }

    /// A seek needs parameter sets in decoding order, even from a sample
    /// whose picture cannot be decoded. A broken header still has a
    /// known end. The iterator stops when it loses the framing.
    pub(in crate::thumbnail) fn remember(&mut self, packet: &[u8]) -> Result<(), Refusal> {
        for unit in Units::sized(packet, self.size_len).flatten() {
            if matches!(
                unit.kind,
                Kind::VideoSet | Kind::SequenceSet | Kind::PictureSet
            ) {
                // A damaged set invalidates its ID. A later good one
                // can replace it before the chosen access point.
                if let Err(error @ (Error::Allocation | Error::Limit(_) | Error::Long(_))) =
                    self.decoder.push(&unit, None)
                {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn pass(&mut self, packet: &[u8]) -> Result<(), Refusal> {
        // Keep predictions across a CRA. Its following leading pictures
        // can still need earlier references when we decode through it.
        let units = Units::sized(packet, self.size_len);
        let decoder = &mut self.decoder;
        for unit in units {
            decoder.push(&unit?, None)?;
            while decoder.next_picture().is_some() {}
        }
        Ok(())
    }

    /// Mark just this packet. Flushing can release pictures on either side
    /// of the one wanted, including a future reference decoded earlier.
    pub(super) fn finish(mut self, packet: &[u8]) -> Result<Decoded, Refusal> {
        let mut selected = None;
        let units = Units::sized(packet, self.size_len);
        let decoder = &mut self.decoder;
        for unit in units {
            decoder.push(&unit?, Some(0))?;
            Self::collect(decoder, &mut selected)?;
        }
        decoder.finish()?;
        Self::collect(decoder, &mut selected)?;
        let shown = selected.ok_or(Refusal::EmptyFrame)?;
        if shown.usability.is_some_and(|v| v.field_sequence) {
            return Err(Refusal::H265(media_h265::Error::Unsupported(
                "field sequence",
            )));
        }
        let pixels = shown.usability.and_then(|v| v.aspect_ratio);
        Ok(Decoded {
            picture: shown.picture,
            pixels: pixels.map(|(x, y)| (u64::from(x), u64::from(y))),
            display: shown.usability.and_then(|v| v.display),
            is_damaged: false,
        })
    }

    fn collect(decoder: &mut Decoder, selected: &mut Option<Shown>) -> Result<(), Refusal> {
        while let Some(shown) = decoder.next_picture() {
            if shown.time.is_some() && selected.replace(shown).is_some() {
                return Err(Refusal::SeveralImages);
            }
        }
        Ok(())
    }
}
