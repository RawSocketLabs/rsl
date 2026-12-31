//! A VP9 packet may put several spatial layers and their hidden references at one time.

use media_vp9::{Decoder, FrameKind, Frames, Header, Headers};

use super::Decoded;
use crate::Refusal;

/// A keyframe replaces every slot and context, even when it is hidden. An intra-only
/// frame can leave other references in use, so it is not enough to restart.
pub(super) fn starts_here(packet: &[u8]) -> bool {
    let Some(first) = Frames::new(packet)
        .ok()
        .and_then(|mut frames| frames.next())
    else {
        return false;
    };
    matches!(Headers::new().read(first), Ok(Header::New(frame)) if frame.kind == FrameKind::Key)
}

/// A packet before the requested one can update slots after showing a picture.
pub(super) fn pass(decoder: &mut Decoder, packet: &[u8]) -> Result<(), Refusal> {
    for frame in Frames::new(packet)? {
        decoder.decode(frame)?;
    }
    Ok(())
}

/// Take the last picture shown in this packet, as libvpx does. In a spatially
/// scalable stream this is normally the highest layer. Inspect the headers first
/// to avoid holding an extra output picture while decoding a later layer.
pub(super) fn finish(decoder: &mut Decoder, packet: &[u8]) -> Result<Decoded, Refusal> {
    let mut frames = Frames::new(packet)?;
    if frames.len() > 1 {
        let mut headers = decoder.headers().clone();
        let mut last = None;
        for (i, bytes) in frames.clone().enumerate() {
            if headers.read(bytes)?.is_shown() {
                last = Some(i);
            }
        }
        for bytes in frames.by_ref().take(last.ok_or(Refusal::EmptyFrame)?) {
            decoder.decode(bytes)?;
        }
    }
    let frame = frames.next().ok_or(Refusal::EmptyFrame)?;
    let shown = decoder.decode(frame)?.ok_or(Refusal::EmptyFrame)?;
    let image = shown.image;
    let across = u64::from(image.render_width) * u64::from(image.format.height);
    let down = u64::from(image.render_height) * u64::from(image.format.width);
    Ok(Decoded {
        picture: shown.picture,
        pixels: Some((across, down)),
        is_damaged: false,
    })
}
