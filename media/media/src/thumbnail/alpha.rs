//! VP9 transparency in Matroska. The second bitstream has its own keyframes.

use std::ops::Shr;

use media_matroska::{Block, Element, Id, Track};
use media_picture::{Edges, Frame, Picture, Sample};
use media_types::Packing;

use super::decoded::{Decoded, MOST, vp9};
use super::shot::Shot;
use crate::input::Input;
use crate::{ErrorKind, Note, Refusal, Source};

/// Where the track stores each mask, in the same order as the color packets.
pub(super) struct Alpha<'a> {
    track: &'a Track,

    /// Whether `BlockAddID` 1 carries alpha for this track.
    declared: bool,

    /// Empty for ordinary tracks. An absent or ambiguous addition still takes
    /// a place so that a later keyframe can restart the stream.
    frames: Vec<Option<Element>>,
}

impl<'a> Alpha<'a> {
    /// About 160 MiB of offsets on a 64-bit host, over 38 hours at 30 fps.
    const LIMIT: usize = 1 << 22;

    pub(super) fn new(track: &'a Track) -> Result<Self, Refusal> {
        let mode = track.video.map_or(0, |video| video.alpha_mode);
        if mode != 0 {
            if track.codec != "V_VP9" {
                return Err(Refusal::Undecoded(format!(
                    "{} with transparency",
                    track.codec
                )));
            }
            if mode != 1 || track.additions.iter().any(|mapping| mapping.id == Some(1)) {
                return Err(Refusal::Vp9Additions);
            }
            if track.timing.packing != Packing::Whole {
                return Err(Refusal::Packed);
            }
        }
        Ok(Self {
            track,
            declared: mode == 1,
            frames: Vec::new(),
        })
    }

    /// Keep file offsets only. The remuxer's notes about extra elements are
    /// capped and need not include all the frames of interest.
    pub(super) fn see(&mut self, block: &Block) -> Result<(), ErrorKind> {
        if self.track.index != block.track || self.track.codec != "V_VP9" {
            return Ok(());
        }
        let refused = |reason| ErrorKind::no_picture(block.track, reason);
        let mut extra = block
            .other
            .iter()
            .filter(|element| element.id == Id::BLOCK_ADDITIONS);
        let first = extra.next();
        if !self.declared {
            return if first.is_none() {
                Ok(())
            } else {
                Err(refused(Refusal::Vp9Additions))
            };
        }

        // An addition belongs to one block. There is no unambiguous frame
        // to associate it with in a lace.
        let count = block.packets().count();
        let single = first.filter(|_| count == 1 && extra.next().is_none());
        let len = self.frames.len();
        let needed = len + count;
        if needed > Self::LIMIT {
            return Err(refused(Refusal::TooManyFrames));
        }
        if needed > self.frames.capacity() {
            // A large lace could otherwise double a capacity just below the limit.
            let capacity = needed.max(8).next_power_of_two();
            self.frames
                .try_reserve_exact(capacity - len)
                .map_err(|_| refused(Refusal::TooManyFrames))?;
        }
        self.frames
            .extend(std::iter::repeat_n(single.cloned(), count));
        Ok(())
    }

    /// Decode only the run ending at the chosen color picture. By now the
    /// color decoder has dropped all its other references.
    pub(super) fn decode(
        &self,
        source: &Source,
        number: usize,
        notes: &[Note],
        color: &mut Decoded,
    ) -> Result<Option<Picture>, ErrorKind> {
        if !self.declared {
            return Ok(None);
        }
        let refused = |reason| ErrorKind::no_picture(self.track.index, reason);
        let frames = self.frames.get(..=number).ok_or(ErrorKind::Changed)?;
        let origin = source.origin();
        let mut input = Input::new(origin.open()?, source.size(), 0);
        let most = MOST.saturating_sub(color.picture.sample_bytes());
        let mut decoding = Box::new(vp9::Decoding::new(most));
        let element = |i: usize| {
            frames[i]
                .as_ref()
                .ok_or_else(|| refused(Refusal::Vp9Additions))
        };
        let mut first = number;
        loop {
            let packet = self.read(&mut input, element(first)?)?;
            if decoding.restart(packet, first == number) || first == 0 {
                break;
            }
            first -= 1;
        }
        for i in first..number {
            let packet = self.read(&mut input, element(i)?)?;
            decoding.pass(packet).map_err(refused)?;
        }
        let last = element(number)?;
        let packet = self.read(&mut input, last)?;
        let mask = decoding.finish(packet).map_err(refused)?.picture;
        drop(decoding);
        origin.check(input.reading())?;
        color.is_damaged |= Note::any_loss_between(notes, element(first)?.at, last.at);
        let size = |picture: &Picture| (picture.format().width, picture.format().height);
        if size(&mask) != size(&color.picture) {
            return Err(refused(media_picture::Error::Alpha.into()));
        }
        let mask = mask
            .try_into_alpha()
            .map_err(|_| refused(Refusal::Vp9Additions))?;
        Ok(Some(mask))
    }

    /// Read just this block's additions, limiting the entire element before
    /// looking inside for the single codec-specific frame.
    fn read<'b>(&self, input: &'b mut Input<'_>, element: &Element) -> Result<&'b [u8], ErrorKind> {
        let refused = |reason| ErrorKind::no_picture(self.track.index, reason);
        let bytes = element.body.end - element.body.start;
        if bytes > Shot::LARGEST {
            return Err(refused(Refusal::LargeFrame { bytes }));
        }
        let body = input.get(element.body.clone())?;
        let packet = element
            .codec_addition(body)
            .map_err(|error| refused(error.into()))?;
        packet.ok_or_else(|| refused(Refusal::Vp9Additions))
    }
}

/// Whether any pixel inside the validated crop is not opaque.
pub(super) fn is_transparent(alpha: &Picture, hidden: Edges) -> bool {
    fn of<S: Sample>(alpha: &Frame<S>, hidden: Edges) -> bool {
        let opaque = u16::MAX.shr(16 - u32::from(alpha.format().luma_bits));
        let plane = alpha.plane(0);
        let across = hidden.left as usize..plane.width() - hidden.right as usize;
        let bottom = plane.height() - hidden.bottom as usize;
        let mut rows = plane.rows().take(bottom).skip(hidden.top as usize);
        rows.any(|row| {
            row[across.clone()]
                .iter()
                .any(|&sample| sample.into() < opaque)
        })
    }
    match alpha {
        Picture::Eight(alpha) => of(alpha, hidden),
        Picture::Sixteen(alpha) => of(alpha, hidden),
    }
}
