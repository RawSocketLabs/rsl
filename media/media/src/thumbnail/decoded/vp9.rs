//! A VP9 packet may put several spatial layers and their hidden references at one time.

use media_vp9::{Decoder, FrameKind, Frames, Header, Headers};

use super::Decoded;
use crate::Refusal;

/// VP9 can replace its entire reference state partway through a packet.
pub(in crate::thumbnail) struct Decoding {
    decoder: Decoder,

    /// Frames before the restart are irrelevant and can themselves be damaged.
    first: usize,
}

impl Decoding {
    pub(super) fn new() -> Self {
        Self {
            decoder: Decoder::new(super::MOST),
            first: 0,
        }
    }

    /// A keyframe replaces every slot and context. When passing a packet on the way
    /// to another, even a trailing hidden keyframe suffices. For the wanted packet
    /// we still need whatever led to the last picture shown.
    fn start(packet: &[u8], wanted: bool) -> Option<usize> {
        let mut headers = Headers::new();
        let mut key = None;
        let mut start = None;
        for (index, bytes) in Frames::new(packet).ok()?.enumerate() {
            let Ok(header) = headers.read(bytes) else {
                continue;
            };
            if matches!(&header, Header::New(frame) if frame.kind == FrameKind::Key) {
                key = Some(index);
            }
            if index == 0 || !wanted || header.is_shown() {
                start = key;
            }
        }
        start
    }

    pub(super) fn is_dependent(packet: &[u8], wanted: bool) -> bool {
        Self::start(packet, wanted).is_none()
    }

    /// Start at the last keyframe that can supply the requested picture.
    pub(super) fn restart(&mut self, packet: &[u8], wanted: bool) -> bool {
        let start = Self::start(packet, wanted);
        self.first = start.unwrap_or(0);
        if start.is_some() {
            self.decoder = Decoder::new(super::MOST);
        }
        start.is_some()
    }

    /// A packet before the requested one can update slots after showing a picture.
    pub(super) fn pass(&mut self, packet: &[u8]) -> Result<(), Refusal> {
        for frame in Frames::new(packet)?.skip(self.first) {
            self.decoder.decode(frame)?;
        }
        Ok(())
    }

    /// Take the last picture shown in this packet, normally the highest spatial
    /// layer. Inspect the headers first to avoid retaining an extra picture while
    /// decoding a later layer.
    pub(super) fn finish(&mut self, packet: &[u8]) -> Result<Decoded, Refusal> {
        let mut frames = Frames::new(packet)?.skip(self.first);
        if frames.len() > 1 {
            let mut headers = self.decoder.headers().clone();
            let mut last = None;
            for (i, bytes) in frames.clone().enumerate() {
                if headers.read(bytes)?.is_shown() {
                    last = Some(i);
                }
            }
            for bytes in frames.by_ref().take(last.ok_or(Refusal::EmptyFrame)?) {
                self.decoder.decode(bytes)?;
            }
        }
        let frame = frames.next().ok_or(Refusal::EmptyFrame)?;
        let shown = self.decoder.decode(frame)?.ok_or(Refusal::EmptyFrame)?;
        let image = shown.image;
        let across = u64::from(image.render_width) * u64::from(image.format.height);
        let down = u64::from(image.render_height) * u64::from(image.format.width);
        Ok(Decoded {
            picture: shown.picture,
            pixels: Some((across, down)),
            is_damaged: false,
        })
    }
}
