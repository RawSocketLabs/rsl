//! A picture as it comes out of its decoder.

mod av1;
mod h264;
mod h265;
mod jpeg;
pub(super) mod vp9;

use media_picture::Picture;

use crate::{Codec, Refusal, Setup};

/// Bytes that decoders may use for pictures.
pub(super) const MOST: u64 = 1 << 30;

/// A picture that was decoded.
pub(super) struct Decoded {
    pub(super) picture: Picture,

    /// How much wider its pixels are than high, if the video says so itself.
    pub(super) pixels: Option<(u64, u64)>,

    /// Default display window inside the decoded picture, in luma samples.
    pub(super) display: Option<media_picture::Edges>,

    /// Whether a part of it is missing or was damaged, or of one that it depends on.
    pub(super) is_damaged: bool,
}

/// Decodes frames up to the one that is wanted.
pub(super) enum Decoding {
    Av1(Box<av1::Decoding>),

    H264(Box<h264::Decoding>),

    H265(Box<h265::Decoding>),

    /// All decoder setup is in the frames themselves.
    Vp9(Box<vp9::Decoding>),

    /// Every picture stands on its own, so there is nothing to keep.
    Jpeg,
}

impl Decoding {
    /// How to start decoding frames with this setup. Checking support for each packet
    /// need not allocate a fresh decoder and its probability tables.
    ///
    /// # Errors
    /// If they can't be decoded at all.
    pub(super) fn constructor(setup: &Setup) -> Result<fn() -> Self, Refusal> {
        match setup.codec {
            Codec::Av1 => Ok(|| Self::Av1(Box::new(av1::Decoding::new()))),
            Codec::H264 => Ok(|| Self::H264(Box::new(h264::Decoding::new()))),
            Codec::H265 if !matches!(setup.stored_name.as_str(), "dvhe" | "dvh1") => {
                Ok(|| Self::H265(Box::new(h265::Decoding::new())))
            }
            Codec::Vp9 => Ok(|| Self::Vp9(Box::new(vp9::Decoding::new(MOST)))),

            // `mjpb` has other headers than JPEG images.
            Codec::Mjpeg if setup.stored_name != "mjpb" => Ok(|| Self::Jpeg),
            _ => Err(Refusal::Undecoded(setup.coding())),
        }
    }

    /// Whether pictures may depend on others at all.
    pub(super) const fn has_dependents(&self) -> bool {
        !matches!(self, Self::Jpeg)
    }

    /// Whether an unmarked independent packet can end an earlier decoding failure.
    pub(super) const fn can_restart(&self) -> bool {
        matches!(self, Self::Av1(_) | Self::Vp9(_))
    }

    /// Prepares for frames with the setup of this number. It is what the container has for the decoder to start with.
    ///
    /// # Errors
    /// If it is needed, and can't be read or isn't there.
    pub(super) fn set_up(&mut self, number: u32, setup: Option<&[u8]>) -> Result<(), Refusal> {
        match self {
            Self::Av1(decoding) => decoding.set_up(number, setup),
            Self::H264(decoding) => decoding.set_up(number, setup),
            Self::H265(decoding) => decoding.set_up(number, setup),
            Self::Jpeg | Self::Vp9(_) => Ok(()),
        }
    }

    /// Whether the picture of `frame` depends on others, though the container may say that decoding can start there.
    pub(super) fn is_dependent(&self, frame: &[u8], wanted: bool) -> bool {
        match self {
            Self::Av1(_) => av1::Decoding::is_dependent(frame),
            Self::H264(decoding) => decoding.is_dependent(frame),
            Self::H265(decoding) => decoding.is_dependent(frame),
            Self::Vp9(_) => vp9::Decoding::is_dependent(frame, wanted),
            Self::Jpeg => false,
        }
    }

    /// Start again at an independent packet even where the container forgot to mark it.
    pub(super) fn restart(&mut self, frame: &[u8], wanted: bool) -> bool {
        match self {
            Self::Av1(decoding) => decoding.restart(frame),
            Self::Vp9(decoding) => decoding.restart(frame, wanted),
            Self::H264(_) | Self::H265(_) | Self::Jpeg => false,
        }
    }

    /// Decodes a frame that the wanted one may depend on.
    ///
    /// # Errors
    /// If it needs something that can't be decoded. What is only broken shows in the wanted picture.
    pub(super) fn pass(&mut self, frame: &[u8]) -> Result<(), Refusal> {
        match self {
            Self::Av1(decoding) => decoding.pass(frame),
            Self::H264(decoding) => decoding.pass(frame),
            Self::H265(decoding) => decoding.pass(frame),
            Self::Vp9(decoding) => decoding.pass(frame),
            Self::Jpeg => Ok(()),
        }
    }

    /// A decoder with delayed output consumes the wanted packet here,
    /// followed only by the packets needed to settle its output.
    pub(super) fn waiting(&mut self, frame: &[u8], wanted: bool) -> Result<bool, Refusal> {
        match self {
            Self::H265(decoding) => decoding.waiting(frame, wanted),
            _ => Ok(false),
        }
    }

    /// Decodes the wanted frame. `stored` is the size that the container says its picture has.
    pub(super) fn finish(self, frame: &[u8], stored: (u32, u32)) -> Result<Decoded, Refusal> {
        match self {
            Self::Av1(decoding) => decoding.finish(frame),
            Self::H264(decoding) => decoding.finish(frame),
            Self::H265(decoding) => decoding.finish(),
            Self::Vp9(mut decoding) => decoding.finish(frame),
            Self::Jpeg => jpeg::decode(frame, stored),
        }
    }
}
