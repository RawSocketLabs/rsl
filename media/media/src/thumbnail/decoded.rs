//! A picture as it comes out of its decoder.

use media_h264::{Decoder, Error, Sets, Setup, Units};
use media_picture::Picture;

use crate::Refusal;

/// A picture that was decoded without any other.
pub(super) struct Decoded {
    pub(super) picture: Picture,

    /// How much wider its pixels are than high, if the video says so itself.
    pub(super) pixels: Option<(u16, u16)>,

    /// Whether a part of it is missing or was damaged.
    pub(super) is_damaged: bool,
}

impl Decoded {
    /// Bytes that decoders may use for pictures.
    const MOST: u64 = 1 << 30;

    /// Decodes a keyframe of H.264. `setup` is what the container has for the decoder to start with. If the frame has
    /// several pictures, as it should not, it is the first.
    pub(super) fn of_h264(setup: &[u8], frame: &[u8]) -> Result<Self, Refusal> {
        let setup = Setup::new(setup)?;
        let mut sets = Sets::default();
        // What is wrong only matters if it is needed.
        let mut fault = None;
        for set in &setup.sets {
            fault = fault.or(sets.add(set).err());
        }
        let mut decoder = Decoder::new(sets.clone(), Self::MOST);
        let mut pixels = None;
        let mut shown = None;
        for unit in Units::sized(frame, setup.size_len) {
            let unit = match unit {
                Ok(unit) => unit,
                Err(error) => {
                    fault = fault.or(Some(error));
                    break;
                }
            };
            fault = fault.or(sets.add(&unit).err());
            if pixels.is_none() {
                let slice = sets.slice(&unit).ok();
                pixels = slice.map(|slice| slice.sequence.usability.as_ref()?.aspect);
            }
            let pushed = decoder.push(&unit, None);
            // Even a unit that is refused may have ended the picture before it.
            shown = decoder.next_picture();
            if shown.is_some() {
                break;
            }
            match pushed {
                Ok(()) => {}
                // It would be gray where the rest of it is.
                Err(error @ Error::Unsupported(_)) => return Err(error.into()),
                Err(error) => fault = fault.or(Some(error)),
            }
        }
        let shown = shown.or_else(|| {
            decoder.finish();
            decoder.next_picture()
        });
        let shown = shown.ok_or_else(|| fault.map_or(Refusal::EmptyFrame, Refusal::from))?;
        Ok(Self {
            picture: shown.picture,
            pixels: pixels.flatten(),
            is_damaged: shown.is_damaged,
        })
    }
}
