//! What a new file does not have of its source, and what Tags then can't say.

use alloc::collections::BTreeSet;

use crate::WriteError;
use crate::ebml::{Field, Id};
use crate::encode::Elements;

/// What of the source is not in a new file, for [`Index::pass_tags`](crate::Index::pass_tags).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gone {
    /// The `TrackUID`s of the tracks.
    pub tracks: BTreeSet<u64>,

    /// Whether the chapters are, and frames of the tracks that are there. Statistics about those are then
    /// wrong, such as `BPS` and `NUMBER_OF_FRAMES`, which many programs add to every file.
    pub time: bool,
}

/// What became of a Tags element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PassedTags {
    /// Whether anything is left of it, so that the new file has it.
    pub any: bool,

    /// How many statistics were taken out because they would be wrong. What goes with tracks and chapters
    /// that are gone is not counted.
    pub statistics: u64,
}

impl Gone {
    /// What `tags` holds that is still right, and how many statistics are not.
    pub(crate) fn tags(&self, tags: &Field<'_>) -> Result<(Elements, u64), WriteError> {
        let mut kept = Elements::new();
        let mut statistics = 0;
        for child in tags.children() {
            let child = child?;
            match child.id() {
                Id::TAG => {
                    let (tag, wrong) = self.tag(&child)?;
                    if let Some(tag) = tag {
                        kept.binary(Id::TAG, tag.as_slice());
                    }
                    statistics += wrong;
                }
                Id::CRC_32 | Id::VOID => {}
                _ => kept.raw(tags.stored(&child)),
            }
        }
        Ok((kept, statistics))
    }

    /// The same of one Tag. `None` if it was only about what is gone, or nothing is left.
    fn tag(&self, tag: &Field<'_>) -> Result<(Option<Elements>, u64), WriteError> {
        let mut kept = Elements::new();
        let (mut names_kept, mut names_gone) = (false, false);
        let (mut statistics, mut has_simple) = (0, false);
        for child in tag.children() {
            let child = child?;
            match child.id() {
                Id::TARGETS => {
                    let mut targets = Elements::new();
                    for target in child.children() {
                        let target = target?;
                        match target.id() {
                            // It is about the track in that chapter. Zero stands for all of the file.
                            Id::TAG_EDITION_UID | Id::TAG_CHAPTER_UID
                                if self.time && target.uint()? != 0 =>
                            {
                                return Ok((None, 0));
                            }
                            Id::TAG_TRACK_UID if self.tracks.contains(&target.uint()?) => {
                                names_gone = true;
                            }
                            id => {
                                names_kept |= id == Id::TAG_TRACK_UID;
                                targets.raw(child.stored(&target));
                            }
                        }
                    }
                    kept.binary(Id::TARGETS, targets.as_slice());
                }
                Id::SIMPLE_TAG if self.time && Self::is_statistic(&child)? => statistics += 1,
                Id::CRC_32 | Id::VOID => {}
                id => {
                    has_simple |= id == Id::SIMPLE_TAG;
                    kept.raw(tag.stored(&child));
                }
            }
        }
        if names_gone && !names_kept {
            return Ok((None, 0));
        }
        // It may have had none to begin with, which is not for a copy to judge.
        let is_left = has_simple || statistics == 0;
        Ok((is_left.then_some(kept), statistics))
    }

    /// Whether a `SimpleTag` is one of those that mkvmerge and ffmpeg make by counting frames.
    fn is_statistic(tag: &Field<'_>) -> Result<bool, WriteError> {
        for child in tag.children() {
            let child = child?;
            if child.id() == Id::TAG_NAME {
                let name = child.text()?;
                let counted = ["BPS", "DURATION", "NUMBER_OF_BYTES", "NUMBER_OF_FRAMES"];
                return Ok(counted.contains(&&name[..]) || name.starts_with("_STATISTICS_"));
            }
        }
        Ok(false)
    }
}
