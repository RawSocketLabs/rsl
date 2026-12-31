//! Dispatch between AVC and AV1 after the first picture sets the format.

use media_picture::{Format, Picture};

use super::timeline::Timeline;
use crate::{Container, ErrorKind, Refusal};

/// Output codec requested before decoding starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// H.264 Constrained Baseline.
    H264,

    /// AV1 Main.
    Av1,
}

impl Target {
    pub(super) fn supports(self, to: Container) -> Result<(), ErrorKind> {
        match (self, to) {
            (_, Container::Mp4 { .. } | Container::Matroska) | (Self::Av1, Container::WebM) => {
                Ok(())
            }
            (Self::H264, _) => Err(ErrorKind::VideoContainer),
            (Self::Av1, _) => Err(ErrorKind::Av1Container),
        }
    }

    pub(super) const fn changed(self) -> Refusal {
        match self {
            Self::H264 => Refusal::H264Encode(media_h264::EncodeError::Changed),
            Self::Av1 => Refusal::Av1Encode(media_av1::EncodeError::Changed),
        }
    }

    pub(super) const fn unsupported(self) -> Refusal {
        match self {
            Self::H264 => Refusal::H264Encode(media_h264::EncodeError::Format),
            Self::Av1 => Refusal::Av1Encode(media_av1::EncodeError::Format),
        }
    }

    pub(super) fn start(
        self,
        timeline: &mut Timeline,
        format: Format,
        quantizer: u8,
        interval: u32,
    ) -> Result<Encoder, Refusal> {
        Ok(match self {
            Self::H264 => Encoder::H264(timeline.h264(format, quantizer)?.key_interval(interval)),
            Self::Av1 => {
                Encoder::Av1(media_av1::Encoder::new(format, quantizer)?.key_interval(interval))
            }
        })
    }
}

/// An encoder produces one complete container sample per displayed picture.
pub(super) enum Encoder {
    /// Length-prefixed NAL units.
    H264(media_h264::Encoder),

    /// A temporal unit with a size field on every OBU.
    Av1(media_av1::Encoder),
}

impl Encoder {
    pub(super) fn request_keyframe(&mut self) {
        match self {
            Self::H264(encoder) => encoder.request_keyframe(),
            Self::Av1(encoder) => encoder.request_keyframe(),
        }
    }

    /// True if this sample can start a new decoder.
    pub(super) fn encode(
        &mut self,
        picture: &Picture,
        sample: &mut Vec<u8>,
    ) -> Result<bool, Refusal> {
        Ok(match self {
            Self::H264(encoder) => encoder.encode(picture, sample)? == media_h264::Kind::IdrSlice,
            Self::Av1(encoder) => encoder.encode(picture, sample)? == media_av1::FrameKind::Key,
        })
    }
}
