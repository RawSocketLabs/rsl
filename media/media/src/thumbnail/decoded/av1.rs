//! AV1 packets from MP4 and Matroska. Each holds one moment, including any hidden frames needed later.

use media_av1::{Decoder, Error, FrameKind, Header, Kind, Setup, Shown, Unit, Units};

use super::Decoded;
use crate::{Codec, Refusal};

/// Keeps the references from one packet to the next.
pub(in crate::thumbnail) struct Decoding {
    decoder: Decoder,

    /// Which setup the decoder has already seen.
    setup: Option<u32>,

    /// A broken unit may have replaced a reference without the decoder seeing it.
    lost_unit: bool,
}

impl Decoding {
    pub(super) fn new() -> Self {
        Self {
            decoder: Decoder::new(super::MOST),
            setup: None,
            lost_unit: false,
        }
    }

    /// A sequence can come in the first packet, in the setup, or in both.
    pub(super) fn set_up(&mut self, number: u32, setup: Option<&[u8]>) -> Result<(), Refusal> {
        if self.setup == Some(number) {
            return Ok(());
        }
        if let Some(bytes) = setup {
            for unit in Setup::new(bytes)?.units {
                let unit = unit?;
                match unit.kind {
                    Kind::Sequence | Kind::Metadata | Kind::Padding | Kind::Other(_) => {
                        self.decoder.push(&unit, None)?;
                    }
                    // A setup must never supply a picture or a reference.
                    _ => return Err(Refusal::Setup(Codec::Av1.to_string())),
                }
            }
        }
        self.setup = Some(number);
        Ok(())
    }

    /// Only a keyframe that replaces all eight slots lets everything before it be skipped.
    pub(super) fn is_dependent(&self, frame: &[u8]) -> bool {
        let mut headers = self.decoder.headers().clone();
        for unit in Units::new(frame) {
            match unit.and_then(|unit| headers.read(&unit)) {
                Ok(None) => {}
                Ok(Some(Header::New(frame))) => {
                    return frame.kind != FrameKind::Key || frame.refreshes != u8::MAX;
                }
                _ => return true,
            }
        }
        true
    }

    /// Decodes everything the wanted packet might depend on, dropping all pictures it shows.
    pub(super) fn pass(&mut self, frame: &[u8]) -> Result<(), Refusal> {
        self.packet(frame, false).map(|_| ())
    }

    /// Takes the first picture shown at the wanted time, even if it was decoded earlier.
    pub(super) fn finish(mut self, frame: &[u8]) -> Result<Decoded, Refusal> {
        let shown = self.packet(frame, true)?.ok_or(Refusal::EmptyFrame)?;
        let size = shown.size;
        let across = u64::from(size.render_width) * u64::from(size.height);
        let down = u64::from(size.render_height) * u64::from(size.width);
        Ok(Decoded {
            picture: shown.picture,
            pixels: Some((across, down)),
            is_damaged: shown.is_damaged || self.lost_unit,
        })
    }

    /// Supply the omitted delimiter so a lower layer never waits for a better one from the next packet.
    fn packet(&mut self, frame: &[u8], wanted: bool) -> Result<Option<Shown>, Refusal> {
        let mut fault = None;
        for unit in Units::new(frame).chain([Ok(Unit::DELIMITER)]) {
            let unit = match unit {
                Ok(unit) => unit,
                Err(error) => {
                    self.lost_unit = true;
                    fault.get_or_insert(error);
                    continue;
                }
            };
            let pushed = self.decoder.push(&unit, None);

            // A refused unit may have finished an earlier picture.
            while let Some(shown) = self.decoder.next_picture() {
                if wanted {
                    return Ok(Some(shown));
                }
            }
            if let Err(error) = pushed {
                match error {
                    Error::Short
                    | Error::Extra
                    | Error::Value(_)
                    | Error::NoSequence
                    | Error::NoFrame
                    | Error::NoReference => {
                        fault.get_or_insert(error);
                    }
                    _ => return Err(error.into()),
                }
            }
        }
        if wanted && let Some(error) = fault {
            return Err(error.into());
        }
        Ok(None)
    }
}
