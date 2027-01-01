//! Decodes frames of Motion JPEG.

use media_jpeg::Decoder;

use super::Decoded;
use crate::Refusal;

/// What every image starts with, up to its first segment.
const START: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Bytes that a picture may take. If it gets finer from scan to scan, decoding needs about three times as much.
const MOST: u64 = super::MOST / 3;

/// Decodes a frame, which is a whole image. `stored` is the size that the container says it has.
pub(super) fn decode(frame: &[u8], stored: (u32, u32)) -> Result<Decoded, Refusal> {
    if frame.is_empty() {
        return Err(Refusal::EmptyFrame);
    }
    let image = Decoder::new(MOST).decode(frame)?;
    // Each would only have every second row, or is something that no one asked for.
    let is_followed = frame[image.size..]
        .windows(START.len())
        .any(|bytes| bytes == START);
    let format = image.picture.format();
    if is_followed || is_half((format.width, format.height), stored) {
        return Err(Refusal::SeveralImages);
    }
    Ok(Decoded {
        display: None,
        picture: image.picture,
        pixels: None,
        is_damaged: image.is_damaged,
    })
}

/// Whether an image of this size has only every second row of pictures that are `stored`, whose other rows are missing. It
/// may have a few more, as those of JPEG images can be rounded up to whole blocks.
fn is_half((width, height): (u32, u32), stored: (u32, u32)) -> bool {
    let half = stored.1 / 2;
    let is_as_wide = width > stored.0 / 4 * 3;
    is_as_wide && height < stored.1 && (half..=half + half / 8).contains(&height)
}
