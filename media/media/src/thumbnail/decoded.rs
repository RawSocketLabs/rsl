//! A picture as it comes out of its decoder.

use media_h264::{Decoder, Error, Kind, Sets, Setup, Shown, SizeLen, SliceKind, Unit, Units};
use media_picture::Picture;

use crate::Refusal;

/// A picture that was decoded.
pub(super) struct Decoded {
    pub(super) picture: Picture,

    /// How much wider its pixels are than high, if the video says so itself.
    pub(super) pixels: Option<(u16, u16)>,

    /// Whether a part of it is missing or was damaged, or of one that it depends on.
    pub(super) is_damaged: bool,
}

/// Decodes frames of H.264 up to the one that is wanted.
pub(super) struct Decoding {
    decoder: Decoder,

    /// The parameter sets so far, for what the wanted picture says of its shape.
    sets: Sets,

    /// How the units of a frame are told apart.
    size_len: SizeLen,

    /// The number of the setup that the decoder has, if any.
    setup: Option<u32>,

    /// The first thing that was wrong. It only matters if the picture does not come.
    fault: Option<Error>,

    /// Whether a parameter set could not be read. If not even its number could, an old one is used in its place.
    has_broken_set: bool,
}

impl Decoding {
    /// Bytes that decoders may use for pictures.
    const MOST: u64 = 1 << 30;

    /// What the units of the wanted picture are given as their time. All others get none.
    const WANTED: Option<i64> = Some(0);

    pub(super) fn new() -> Self {
        Self {
            decoder: Decoder::new(Sets::default(), Self::MOST),
            sets: Sets::default(),
            size_len: SizeLen::Four,
            setup: None,
            fault: None,
            has_broken_set: false,
        }
    }

    /// Prepares for frames with the setup of this number, unless they were the last already. It is what the container has
    /// for the decoder to start with.
    pub(super) fn set_up(&mut self, number: u32, setup: &[u8]) -> Result<(), Refusal> {
        if self.setup == Some(number) {
            return Ok(());
        }
        let setup = Setup::new(setup)?;
        self.setup = Some(number);
        self.size_len = setup.size_len;
        for set in &setup.sets {
            self.add(set);
            let pushed = self.decoder.push(set, None);
            self.note(pushed.err());
        }
        Ok(())
    }

    /// Whether the picture of `frame` depends on others, though the container may say that decoding can start there. Some
    /// encoders renew a part of each picture instead of making keyframes, and mark where that starts over.
    pub(super) fn is_dependent(&self, frame: &[u8]) -> bool {
        let mut sets = self.sets.clone();
        let mut structure = None;
        for unit in Units::sized(frame, self.size_len).map_while(Result::ok) {
            // One that is broken shows when it is decoded.
            let _ = sets.add(&unit);
            let Ok(slice) = sets.slice(&unit) else {
                continue;
            };
            // The second field of a keyframe may depend on the first.
            if *structure.get_or_insert(slice.structure) != slice.structure {
                break;
            }
            if slice.kind != SliceKind::I {
                return true;
            }
        }
        false
    }

    /// Decodes a frame that the wanted one may depend on. Those that no other depends on are left out.
    ///
    /// # Errors
    /// If it needs something that can't be decoded. What is only broken shows in the wanted picture.
    pub(super) fn pass(&mut self, frame: &[u8]) -> Result<(), Refusal> {
        for unit in Units::sized(frame, self.size_len) {
            let Ok(unit) = unit.map_err(|error| self.note(Some(error))) else {
                break;
            };
            if matches!(unit.kind, Kind::Slice | Kind::Partition) && unit.importance == 0 {
                continue;
            }
            self.add(&unit);
            let pushed = self.decoder.push(&unit, None);
            while self.decoder.next_picture().is_some() {}
            self.check(pushed)?;
        }
        Ok(())
    }

    /// Decodes the wanted frame. If it has several pictures, as it should not, it is the first.
    pub(super) fn finish(mut self, frame: &[u8]) -> Result<Decoded, Refusal> {
        let mut pixels = None;
        let mut shown = None;
        for unit in Units::sized(frame, self.size_len) {
            let Ok(unit) = unit.map_err(|error| self.note(Some(error))) else {
                break;
            };
            self.add(&unit);
            if pixels.is_none() {
                let slice = self.sets.slice(&unit).ok();
                pixels = slice.map(|slice| slice.sequence.usability.as_ref()?.aspect);
            }
            let pushed = self.decoder.push(&unit, Self::WANTED);
            // Even a unit that is refused may have ended the picture before it.
            shown = self.wanted();
            if shown.is_some() {
                break;
            }
            self.check(pushed)?;
        }
        let shown = shown.or_else(|| {
            self.decoder.finish();
            self.wanted()
        });
        let fault = self.fault;
        let shown = shown.ok_or_else(|| fault.map_or(Refusal::EmptyFrame, Refusal::from))?;
        Ok(Decoded {
            picture: shown.picture,
            pixels: pixels.flatten(),
            is_damaged: shown.is_damaged || self.has_broken_set,
        })
    }

    /// The wanted picture if it is ready. Those before it are dropped.
    fn wanted(&mut self) -> Option<Shown> {
        loop {
            let shown = self.decoder.next_picture()?;
            if shown.time == Self::WANTED {
                return Some(shown);
            }
        }
    }

    fn add(&mut self, unit: &Unit<'_>) {
        let fault = self.sets.add(unit).err();
        // One that uses what can't be decoded was read well enough.
        self.has_broken_set |= !matches!(fault, None | Some(Error::Unsupported(_)));
        self.note(fault);
    }

    fn check(&mut self, pushed: Result<(), Error>) -> Result<(), Refusal> {
        match pushed {
            // The picture would be gray where that is.
            Err(error @ Error::Unsupported(_)) => Err(error.into()),
            other => {
                self.note(other.err());
                Ok(())
            }
        }
    }

    fn note(&mut self, fault: Option<Error>) {
        if self.fault.is_none() {
            self.fault = fault;
        }
    }
}
