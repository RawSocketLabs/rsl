//! Completeness of a scalable AV1 temporal unit, shared by picture consumers.

use media_av1::{Error, Header, Headers, Kind, Unit};

/// Which spatial layers last coded a hidden frame in this packet.
#[derive(Default)]
pub(crate) struct Layers([bool; 4]);

impl Layers {
    /// Section 7.5 requires a final shown picture for each coded layer of
    /// scalable video. A non-scalable packet may end with hidden references.
    /// Return true when the decoder will skip the unit's layer.
    pub(crate) fn skipped(&mut self, headers: &Headers, unit: &Unit<'_>) -> Result<bool, Error> {
        if matches!(unit.kind, Kind::Frame | Kind::FrameHeader)
            && headers.sequence().is_some_and(|s| s.points[0].layers != 0)
        {
            let layer = usize::from(unit.layer.unwrap_or_default().spatial);
            self.0[layer] = match headers.clone().read(unit)? {
                Some(Header::New(frame)) => !frame.is_shown,
                Some(Header::Again(_)) => false,
                None => return Ok(true),
                _ => return Err(Error::NoFrame),
            };
        }
        Ok(false)
    }

    pub(crate) fn incomplete(&self) -> bool {
        self.0.contains(&true)
    }
}
