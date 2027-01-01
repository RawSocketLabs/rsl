//! Reads the headers of a stream one after another, as they depend on each other.

use alloc::sync::Arc;
use core::array;
use core::ops::{BitAnd, Shr};

use crate::bits::Bits;
use crate::frame::{Frame, FrameKind, Group, Start};
use crate::{Error, Kind, Layer, Sequence, Unit};

/// Reads the headers of a stream, unit by unit. What a frame header says can depend on the frames in the 8 slots that
/// later frames are predicted from, so it keeps the headers of those.
///
/// If the stream has several sets of layers to choose from, it takes the first one, which is the best
/// ([`Sequence::points`]), and skips what doesn't belong to it.
#[derive(Clone, Debug, Default)]
pub struct Headers {
    /// The last sequence header, unless it could not be read.
    sequence: Option<Arc<Sequence>>,

    /// The frames that later ones can depend on.
    slots: Slots,

    /// The frame of which some tiles are still missing.
    open: Option<Open>,
}

/// What the header of a frame says.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Header {
    /// There is a new frame. Its tiles follow, if they are not in the same unit.
    New(Arc<Frame>),

    /// An earlier frame is shown now.
    Again(Again),
}

/// An earlier frame that is shown now (`show_existing_frame`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Again {
    /// Which slot it is in (`frame_to_show_map_idx`).
    pub slot: u8,

    /// The frame. If it is a [keyframe](FrameKind::Key), it goes to all slots now, and nothing after this depends on
    /// anything before.
    pub frame: Arc<Frame>,

    /// When it is shown, like [`Frame::presentation_time`].
    pub presentation_time: Option<u32>,
}

/// A frame of which some tiles are still missing.
#[derive(Clone, Debug)]
struct Open {
    /// Its header.
    frame: Arc<Frame>,

    /// Its tiles must have the same layer, including whether the unit names one (section 7.5).
    layer: Option<Layer>,

    /// The tile that has to come next.
    next: u32,
}

/// The slots that frames are kept in while others can depend on them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Slots {
    /// Ordinary decoded headers, also used for a camera's primary state.
    entries: [Slot; 8],

    /// For camera tiles, prediction uses external samples with the camera's own dimensions.
    pub(crate) external_samples: bool,
}

/// What is known of the frame in a slot.
#[derive(Clone, Debug)]
enum Slot {
    /// Not much. Either there has been no frame yet, or its header could not be read.
    Lost {
        /// Its place in the order of showing, if a later frame said it.
        order_hint: Option<u8>,

        /// Whether a keyframe may have been lost here. If that is shown later, it goes to all slots.
        may_be_key: bool,
    },

    /// All that its header says.
    Frame {
        /// The header itself.
        frame: Arc<Frame>,

        /// Whether it is a keyframe that has been shown from here, which can only be done once.
        was_shown: bool,
    },
}

impl Default for Slot {
    /// If the stream had a keyframe here before the first frame that is read, that one isn't expected to be shown still.
    fn default() -> Self {
        Self::Lost {
            order_hint: None,
            may_be_key: false,
        }
    }
}

/// Which slots lose their frames if a header can't be read.
#[derive(Clone, Copy, Debug)]
struct Loss {
    /// The slots that its frame was to go to, the lowest bit of which stands for slot 0.
    slots: u8,

    /// Whether the frame may be a keyframe.
    may_be_key: bool,
}

impl Loss {
    /// What is lost as long as nothing is known of the frame.
    const ALL: Self = Self {
        slots: 0xFF,
        may_be_key: true,
    };
}

impl Slots {
    /// The header of the frame in a slot, of which there are 8.
    pub(crate) fn get(&self, slot: u8) -> Option<&Arc<Frame>> {
        match &self.entries[usize::from(slot)] {
            Slot::Frame { frame, .. } => Some(frame),
            Slot::Lost { .. } => None,
        }
    }

    /// The same, for a frame that can't be read without it.
    pub(crate) fn frame(&self, slot: u8) -> Result<&Arc<Frame>, Error> {
        self.get(slot).ok_or(Error::NoReference)
    }

    /// The place of the frame in a slot in the order of showing.
    pub(crate) fn order_hint(&self, slot: u8) -> Result<u8, Error> {
        if self.external_samples {
            return Ok(0);
        }
        match &self.entries[usize::from(slot)] {
            Slot::Frame { frame, .. } => Ok(frame.order_hint),
            Slot::Lost { order_hint, .. } => order_hint.ok_or(Error::NoReference),
        }
    }

    /// Reads these places for all slots (`ref_order_hint`). A slot with another one has lost its frame.
    pub(crate) fn read_hints(
        &mut self,
        bits: &mut Bits<'_>,
        sequence: &Sequence,
    ) -> Result<(), Error> {
        for (number, slot) in (0..).zip(0..self.entries.len()) {
            let order_hint = bits.byte(sequence.order_hint_bits.into())?;
            if self.order_hint(number) != Ok(order_hint) {
                self.entries[slot] = Slot::Lost {
                    order_hint: Some(order_hint),
                    may_be_key: self.may_be_key(number),
                };
            }
        }
        Ok(())
    }

    /// Whether the frame that should be in a slot may be a keyframe. If another one is there, nothing is known of it.
    fn may_be_key(&self, slot: u8) -> bool {
        match &self.entries[usize::from(slot)] {
            Slot::Frame { .. } => true,
            Slot::Lost { may_be_key, .. } => *may_be_key,
        }
    }

    /// Forgets the frames that a header would have replaced.
    fn forget(&mut self, loss: Loss) {
        for (number, slot) in self.entries.iter_mut().enumerate() {
            if loss.slots.shr(number).bitand(1) == 1 {
                *slot = Slot::Lost {
                    order_hint: None,
                    may_be_key: loss.may_be_key,
                };
            }
        }
    }

    /// Forgets the places that are only known from what headers said of other frames.
    fn forget_hints(&mut self) {
        for slot in &mut self.entries {
            if let Slot::Lost { order_hint, .. } = slot {
                *order_hint = None;
            }
        }
    }

    /// Shows the frame in a slot. A keyframe goes to all slots then (section 7.21).
    fn show(&mut self, slot: u8) -> Result<Arc<Frame>, Error> {
        let Slot::Frame { frame, was_shown } = &self.entries[usize::from(slot)] else {
            return Err(Error::NoReference);
        };
        if !frame.is_showable || *was_shown {
            return Err(Error::Value("frame_to_show_map_idx"));
        }
        let frame = Arc::clone(frame);
        if frame.kind == FrameKind::Key {
            self.entries = array::from_fn(|_| Slot::Frame {
                frame: Arc::clone(&frame),
                was_shown: true,
            });
        }
        Ok(frame)
    }

    /// Puts a frame into the slots that its header names.
    fn store(&mut self, frame: &Arc<Frame>) {
        for (number, slot) in (0..).zip(&mut self.entries) {
            if frame.goes_to(number) {
                *slot = Slot::Frame {
                    frame: Arc::clone(frame),
                    was_shown: false,
                };
            }
        }
    }
}

impl Headers {
    /// Those of a stream of which nothing has been read yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The last sequence header, unless there was none or it could not be read.
    #[must_use]
    pub const fn sequence(&self) -> Option<&Arc<Sequence>> {
        self.sequence.as_ref()
    }

    /// Reads the next unit of the stream. All of them have to come here, in the order of the stream. `None` means that
    /// it says nothing of a frame, or that it only has more of the last one.
    ///
    /// # Errors
    ///
    /// If the unit breaks a rule, ends too early or depends on something that is missing. The next one can be read all
    /// the same. Frames that depend on a lost one are refused with [`Error::NoReference`] if their headers can't be read
    /// without it. If they can, they are given as usual.
    pub fn read(&mut self, unit: &Unit<'_>) -> Result<Option<Header>, Error> {
        self.read_all(unit).map(|(header, _)| header)
    }

    /// The same, and the tiles that the unit has. They are those of its own header, or else of the last one.
    pub(crate) fn read_all<'a>(
        &mut self,
        unit: &Unit<'a>,
    ) -> Result<(Option<Header>, Option<Group<'a>>), Error> {
        match unit.kind {
            Kind::Sequence => self.read_sequence(unit.body).map(|()| (None, None)),
            Kind::Delimiter => {
                self.open = None;
                Ok((None, None))
            }
            _ if !self.is_wanted(unit.layer) => Ok((None, None)),
            Kind::FrameHeader | Kind::Frame => {
                let (header, tiles) = self.read_frame(unit)?;
                Ok((Some(header), tiles))
            }
            Kind::Tiles => self.read_tiles(unit).map(|tiles| (None, Some(tiles))),
            Kind::RepeatedHeader if self.open.is_none() => Err(Error::NoFrame),
            Kind::TileList => Err(Error::TileList),
            Kind::RepeatedHeader | Kind::Metadata | Kind::Padding | Kind::Other(_) => {
                Ok((None, None))
            }
        }
    }

    /// The header of the frame in a slot, of which there are 8.
    pub(crate) fn slot(&self, slot: u8) -> Option<&Arc<Frame>> {
        self.slots.get(slot)
    }

    /// Whether some tiles of the last frame are still missing.
    pub(crate) const fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Camera tiles take their samples from the application. With order hints disabled, even
    /// an external reference has a known hint. A primary reference still needs a real header.
    pub(crate) fn camera(&self, unit: &Unit<'_>) -> Result<Arc<Frame>, Error> {
        if self.is_open() || unit.kind != Kind::FrameHeader {
            return Err(Error::Value("camera frame header"));
        }
        if self
            .sequence
            .as_ref()
            .is_some_and(|s| s.order_hint_bits != 0)
        {
            return Err(Error::Value("camera sequence"));
        }
        let mut input = self.clone();
        input.slots.external_samples = true;
        match input.read(unit)? {
            Some(Header::New(frame)) => Ok(frame),
            _ => Err(Error::Value("camera frame header")),
        }
    }

    /// Forgets all frames, as what follows is another part of the stream.
    pub(crate) fn restart(&mut self) {
        self.open = None;
        self.slots = Slots::default();
    }

    /// Whether a unit belongs to the first set of layers. One that doesn't say its layer always does.
    pub(crate) fn is_wanted(&self, layer: Option<Layer>) -> bool {
        let sequence = self.sequence.as_ref();
        let point = sequence.and_then(|sequence| sequence.points.first());
        match (layer, point) {
            (Some(layer), Some(point)) => layer.is_in(point.layers),
            _ => true,
        }
    }

    /// Reads a sequence header. Unless it is the same as the last one, no frame can depend on those before it.
    fn read_sequence(&mut self, body: &[u8]) -> Result<(), Error> {
        let sequence = Sequence::read(body);
        if self.sequence.as_deref() != sequence.as_ref().ok() {
            self.open = None;
            self.sequence = None;
            self.slots = Slots::default();
        }
        let sequence = sequence?;
        self.sequence.get_or_insert_with(|| Arc::new(sequence));
        Ok(())
    }

    /// Reads a unit that starts with the header of a frame. If it can't be read, the slots that the frame was to go to
    /// lose theirs, as what they had is not what the stream goes on with.
    fn read_frame<'a>(&mut self, unit: &Unit<'a>) -> Result<(Header, Option<Group<'a>>), Error> {
        self.open = None;
        let mut loss = Loss::ALL;
        let header = self.read_header(unit, &mut loss);
        match &header {
            Ok((Header::New(frame), _)) => self.slots.store(frame),
            Ok((Header::Again(_), _)) => {}
            Err(error) => {
                self.slots.forget(loss);
                // What a damaged header says of other frames may be as wrong as the rest of it.
                if *error != Error::NoReference {
                    self.slots.forget_hints();
                }
            }
        }
        header
    }

    /// Reads the header of a frame and what follows it, and lowers `loss` to what is lost if that fails.
    fn read_header<'a>(
        &mut self,
        unit: &Unit<'a>,
        loss: &mut Loss,
    ) -> Result<(Header, Option<Group<'a>>), Error> {
        let sequence = &self.sequence.clone().ok_or(Error::NoSequence)?;
        let is_whole = unit.kind == Kind::Frame;
        let mut bits = Bits::new(unit.body);
        let showing = match Start::read(&mut bits, sequence)? {
            Start::New(showing) => showing,
            Start::Again {
                slot,
                presentation_time,
            } => {
                // Only a keyframe goes to all slots when it is shown.
                let is_key = self
                    .slots
                    .get(slot)
                    .map(|frame| frame.kind == FrameKind::Key);
                if !is_key.unwrap_or_else(|| self.slots.may_be_key(slot)) {
                    loss.slots = 0;
                }
                if is_whole {
                    return Err(Error::Value("show_existing_frame"));
                }
                bits.finish()?;
                let again = Again {
                    slot,
                    frame: self.slots.show(slot)?,
                    presentation_time,
                };
                return Ok((Header::Again(again), None));
            }
        };
        loss.may_be_key = showing.is_key();
        let layer = unit.layer.unwrap_or_default();
        let slots = &mut self.slots;
        let frame = Frame::read(&mut bits, showing, sequence, layer, slots, &mut loss.slots)?;
        let frame = Arc::new(frame);
        let tiles = if is_whole {
            bits.align()?;
            Some(frame.tiles.read_group(&mut bits, false)?)
        } else {
            bits.finish()?;
            self.open = Some(Open {
                frame: Arc::clone(&frame),
                layer: unit.layer,
                next: 0,
            });
            None
        };
        Ok((Header::New(frame), tiles))
    }

    /// Reads which tiles a unit has, to know when the frame is complete.
    fn read_tiles<'a>(&mut self, unit: &Unit<'a>) -> Result<Group<'a>, Error> {
        let open = self.open.as_mut().filter(|open| open.layer == unit.layer);
        let open = open.ok_or(Error::NoFrame)?;
        let tiles = &open.frame.tiles;
        let group = tiles.read_group(&mut Bits::new(unit.body), true)?;
        if group.first != open.next {
            return Err(Error::Value("tg_start"));
        }
        open.next = group.last + 1;
        if open.next == tiles.count() {
            self.open = None;
        }
        Ok(group)
    }
}
