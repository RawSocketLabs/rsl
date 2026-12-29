//! Decodes images that get finer from scan to scan (annex G).

use alloc::vec::Vec;
use core::ops::{BitAnd, BitAndAssign, BitOrAssign, Shl, Shr};

use media_picture::Frame;

use super::Error;
use super::bits::{Bits, Damaged, scaled};
use super::header::Band;
use super::scan::{Plane, Scan, Target, show};
use crate::tables::PLACES;

/// The numbers of all blocks, as far as they are known. Only at the end samples are made of them.
#[derive(Clone, Debug)]
pub(super) struct Numbers {
    /// Those of each plane.
    planes: Vec<Own>,
}

/// The numbers of a plane.
#[derive(Clone, Debug)]
struct Own {
    /// How many blocks are in a row.
    across: usize,

    /// The numbers of each, in the order of the file. They are not multiplied with their steps.
    blocks: Vec<[i16; 64]>,

    /// Which of them are not 0, from the lowest bit on. The first one is left out.
    others: Vec<u64>,

    /// How large the steps are, in the same order. There are some once there was a scan with this plane.
    steps: Option<[u16; 64]>,
}

impl Numbers {
    /// Those for a frame, which are all 0. They take a little more than twice as much memory.
    pub(super) fn new(frame: &mut Frame<u8>) -> Result<Self, Error> {
        let mut planes = Vec::new();
        for plane in 0..frame.format().layout.planes() {
            let stored = frame.stored_mut(plane);
            let across = stored.stride() / 8;
            let count = stored.into_samples().len() / 64;
            planes.push(Own {
                across,
                blocks: filled([0; 64], count)?,
                others: filled(0, count)?,
                steps: None,
            });
        }
        Ok(Self { planes })
    }

    /// Keeps the steps of the planes of a scan, if it is their first. The file may use their tables for others later.
    pub(super) fn keep_steps(&mut self, scan: &Scan<'_>) {
        for plane in &scan.planes {
            let own = &mut self.planes[plane.part.plane];
            own.steps.get_or_insert(*plane.steps);
        }
    }

    /// Makes the samples of a frame, which has to be the one that these are for.
    pub(super) fn draw(&self, frame: &mut Frame<u8>) {
        for (index, own) in self.planes.iter().enumerate() {
            let Some(steps) = &own.steps else {
                continue;
            };
            let stored = frame.stored_mut(index);
            let stride = stored.stride();
            let samples = stored.into_samples();
            for (at, (numbers, &others)) in own.blocks.iter().zip(&own.others).enumerate() {
                let mut block = [0; 64];
                block[0] = scaled(numbers[0].into(), steps[0]);
                for place in Places(others) {
                    let to = usize::from(PLACES[place]);
                    block[to] = scaled(numbers[place].into(), steps[place]);
                }
                let start = 8 * (at / own.across * stride + at % own.across);
                show(&block, others != 0, &mut samples[start..], stride);
            }
        }
    }
}

/// This many of `one`.
fn filled<T: Clone>(one: T, count: usize) -> Result<Vec<T>, Error> {
    let mut all = Vec::new();
    all.try_reserve_exact(count).map_err(|_| Error::Memory)?;
    all.resize(count, one);
    Ok(all)
}

/// The places of the bits that are set, from the lowest one on.
struct Places(u64);

impl Places {
    /// The next one, which stays there.
    #[inline]
    fn peek(&self) -> Option<usize> {
        (self.0 != 0).then_some(self.0.trailing_zeros() as usize)
    }
}

impl Iterator for Places {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        let place = self.peek()?;
        // This takes the lowest one away.
        self.0.bitand_assign(self.0 - 1);
        Some(place)
    }
}

impl Target for Numbers {
    #[inline]
    fn unit(
        &mut self,
        plane: &mut Plane<'_>,
        unit: (usize, usize),
        bits: &mut Bits<'_>,
    ) -> Result<(), Damaged> {
        let own = &mut self.planes[plane.part.plane];
        for (left, top) in plane.part.places(unit) {
            let at = top * own.across + left;
            let (numbers, others) = (&mut own.blocks[at], &mut own.others[at]);
            match (plane.band.start, plane.band.is_finer) {
                (0, false) => {
                    bits.fill();
                    let size = bits.value(plane.codes[0])?;
                    plane.last = plane.last.wrapping_add(bits.number(size)?);
                    numbers[0] = raised(plane.last, plane.band.low);
                }
                (0, true) => {
                    bits.fill();
                    let bit = i16::from(bits.bit()).shl(plane.band.low);
                    numbers[0].bitor_assign(bit);
                }
                (_, false) => plane.first(numbers, others, bits)?,
                (_, true) => plane.finer(numbers, others, bits)?,
            }
            bits.check()?;
        }
        Ok(())
    }
}

impl Plane<'_> {
    /// Reads the numbers of a block that come in the first scan with this band (section G.1.2.2).
    #[inline]
    fn first(
        &mut self,
        numbers: &mut [i16; 64],
        others: &mut u64,
        bits: &mut Bits<'_>,
    ) -> Result<(), Damaged> {
        if self.empty > 0 {
            self.empty -= 1;
            return Ok(());
        }
        let Band {
            start, end, low, ..
        } = self.band;
        let mut place = start;
        while place < end {
            bits.fill();
            let value = bits.value(self.codes[1])?;
            let (zeros, size) = (value.shr(4_u32), value.bitand(0x0F));
            if size == 0 && zeros < 15 {
                self.empty = bits.run(zeros) - 1;
                return Ok(());
            }
            place += usize::from(zeros);
            if size > 0 {
                let number = bits.number(size)?;
                *numbers[..end].get_mut(place).ok_or(Damaged)? = raised(number, low);
                others.bitor_assign(1_u64.shl(place));
            }
            place += 1;
        }
        // Its zeros may not go on into the next band.
        if place > end { Err(Damaged) } else { Ok(()) }
    }

    /// Reads one more bit of the numbers of a block (section G.1.2.3).
    #[inline]
    fn finer(
        &mut self,
        numbers: &mut [i16; 64],
        others: &mut u64,
        bits: &mut Bits<'_>,
    ) -> Result<(), Damaged> {
        let Band {
            start, end, low, ..
        } = self.band;
        let bit = 1_i16.shl(low);
        // Those that were not 0 before get their next bit when it is their turn.
        let mut known = Places(others.bitand(self.band.mask()));
        let mut place = start;
        while self.empty == 0 && place < end {
            bits.fill();
            let value = bits.value(self.codes[1])?;
            let (zeros, size) = (value.shr(4_u32), value.bitand(0x0F));
            let new = match size {
                0 if zeros < 15 => {
                    self.empty = bits.run(zeros);
                    break;
                }
                // 16 zeros, of which the last one is where a new number would be.
                0 => 0,
                1 if bits.bit() => bit,
                1 => -bit,
                _ => return Err(Damaged),
            };
            // It comes after that many that are still 0, without counting those that aren't.
            place += usize::from(zeros);
            while let Some(own) = known.peek().filter(|&own| own <= place) {
                known.next();
                correct(&mut numbers[own], bit, bits);
                place += 1;
            }
            let number = numbers[..end].get_mut(place).ok_or(Damaged)?;
            if new != 0 {
                *number = new;
                others.bitor_assign(1_u64.shl(place));
            }
            place += 1;
        }
        if self.empty > 0 {
            self.empty -= 1;
            for own in known {
                correct(&mut numbers[own], bit, bits);
            }
        }
        Ok(())
    }
}

/// Reads whether a number is farther from 0 by this bit.
#[inline]
fn correct(number: &mut i16, bit: i16, bits: &mut Bits<'_>) {
    bits.fill();
    if bits.bit() {
        *number = number.saturating_add(if *number < 0 { -bit } else { bit });
    }
}

/// A number of which this many of the lowest bits were left out. Only in damaged or made-up data is it too large.
#[inline]
fn raised(number: i32, low: u8) -> i16 {
    scaled(number, 1_u16.shl(low))
}
