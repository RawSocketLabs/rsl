//! The units that AV1 is stored in, and what the header of a sequence of pictures says of their colors.

use std::ops::{BitAnd, BitOr, Shl, Shr};

use crate::codec_string::Colors;
use crate::coding::Bits;

/// A unit, which is called an OBU there (section 5.3 of the AV1 bitstream specification).
pub(crate) struct Unit<'a> {
    kind: u8,

    body: &'a [u8],

    /// What follows it.
    pub(crate) rest: &'a [u8],
}

impl<'a> Unit<'a> {
    const SEQUENCE_HEADER: u8 = 1;

    /// The first of `units`. `None` if it does not end in them.
    pub(crate) fn first(units: &'a [u8]) -> Option<Self> {
        let (&header, rest) = units.split_first()?;
        let (has_extension, has_size) = (header.bitand(4) != 0, header.bitand(2) != 0);
        let kind = header.shr(3_u32).bitand(0b1111);
        let rest = rest.get(usize::from(has_extension)..).unwrap_or_default();
        if !has_size {
            // It takes all that is left.
            return Some(Self {
                kind,
                body: rest,
                rest: &[],
            });
        }
        // Seven bits of the size in each byte, the lowest first. The last has no highest bit.
        let last = rest.iter().take(8).position(|&byte| byte < 0x80)?;
        let (size, body) = rest.split_at(last + 1);
        let size = size.iter().rev();
        let size = size.fold(0_u64, |size, &byte| {
            size.shl(7_u32).bitor(u64::from(byte.bitand(0x7F)))
        });
        let (body, rest) = body.split_at_checked(usize::try_from(size).ok()?)?;
        Some(Self { kind, body, rest })
    }

    /// What the first header among `units` says of the colors, which is nothing if there is no header. `None` if it
    /// can not be read.
    pub(crate) fn colors(mut units: &[u8]) -> Option<Colors> {
        while !units.is_empty() {
            let unit = Unit::first(units)?;
            if unit.kind == Self::SEQUENCE_HEADER {
                return Self::read_colors(&mut Bits::new(unit.body));
            }
            units = unit.rest;
        }
        Some(Colors::default())
    }

    /// Goes through the header up to the colors (section 5.5 of the AV1 bitstream specification).
    fn read_colors(bits: &mut Bits) -> Option<Colors> {
        const SRGB: [u32; 3] = [1, 13, 0];
        let profile = bits.take(3)?;
        bits.take(1)?;
        let is_reduced = bits.flag()?;
        if is_reduced {
            bits.take(5)?;
        } else {
            Self::skip_timing(bits)?;
        }
        let (width, height) = (bits.take(4)?, bits.take(4)?);
        bits.skip(width + 1 + height + 1)?;
        // Whether frames have numbers, and the sizes of those.
        if !is_reduced && bits.flag()? {
            bits.skip(4 + 3)?;
        }
        bits.skip(3)?;
        if !is_reduced {
            Self::skip_tools(bits)?;
        }
        bits.skip(3)?;
        let is_deep = bits.flag()?;
        if profile == 2 && is_deep {
            bits.skip(1)?;
        }
        let is_gray = profile != 1 && bits.flag()?;
        let is_described = bits.flag()?;
        let numbers = if is_described {
            Some([bits.take(8)?, bits.take(8)?, bits.take(8)?])
        } else {
            None
        };
        let is_full = (!is_gray && numbers == Some(SRGB)) || bits.flag()?;
        Some(Colors::new(numbers, Some(is_full)))
    }

    /// What comes before the size of pictures: how they are timed, and what each way to play them asks of a
    /// decoder.
    fn skip_timing(bits: &mut Bits) -> Option<()> {
        // Bits in each delay, if there are any.
        let mut delay = None;
        if bits.flag()? {
            bits.skip(32 + 32)?;
            let is_even = bits.flag()?;
            if is_even {
                bits.skip_variable()?;
            }
            if bits.flag()? {
                delay = Some(bits.take(5)? + 1);
                bits.skip(32 + 5 + 5)?;
            }
        }
        let has_display_delay = bits.flag()?;
        let ways = bits.take(5)? + 1;
        for _ in 0..ways {
            bits.skip(12)?;
            let level = bits.take(5)?;
            if level > 7 {
                bits.skip(1)?;
            }
            if let Some(delay) = delay
                && bits.flag()?
            {
                bits.skip(2 * delay + 1)?;
            }
            if has_display_delay && bits.flag()? {
                bits.skip(4)?;
            }
        }
        Some(())
    }

    /// Which tools the pictures are coded with, as far as a still picture does not have them.
    fn skip_tools(bits: &mut Bits) -> Option<()> {
        bits.skip(4)?;
        let has_order = bits.flag()?;
        if has_order {
            bits.skip(2)?;
        }
        let is_chosen_later = bits.flag()?;
        let may_be_screen = is_chosen_later || bits.flag()?;
        if may_be_screen {
            let is_chosen_later = bits.flag()?;
            if !is_chosen_later {
                bits.skip(1)?;
            }
        }
        if has_order {
            bits.skip(3)?;
        }
        Some(())
    }
}
