//! What a packet says about itself, and where its frames are (RFC 6716 section 3).

use core::ops::{BitAnd, Shr};

use crate::Error;

/// A packet, split into its frames. None of them was decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    /// What its first byte says of all frames.
    kind: Kind,

    /// The size of each frame. Those after `count` are 0.
    sizes: [u16; MOST_FRAMES],

    /// How many frames there are.
    count: u8,

    /// The frames, one after the other.
    body: &'a [u8],
}

/// The packets of several streams, which are one after the other in what containers store as one (RFC 7845 section 3).
/// If one can't be read, neither can those after it.
#[derive(Clone, Debug)]
pub(crate) struct Packets<'a> {
    /// Those that were not read yet.
    rest: &'a [u8],

    /// How many streams they are for.
    left: usize,
}

/// How to tell where a packet ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing {
    /// It takes all bytes there are (section 3).
    All,

    /// It has one more size, that of the last frame, or of all if they have the same (appendix B).
    Delimited,
}

/// Which parts of the codec a frame uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Only the one made for speech, for low rates.
    Silk,

    /// SILK for what is below 8 kHz, and CELT for what is above.
    Hybrid,

    /// Only the one for music and for short delays.
    Celt,
}

/// How high the sound of a frame goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bandwidth {
    /// Up to 4 kHz.
    Narrow,

    /// Up to 6 kHz.
    Medium,

    /// Up to 8 kHz.
    Wide,

    /// Up to 12 kHz.
    SuperWide,

    /// Up to 20 kHz.
    Full,
}

/// The first byte of a packet, but for how many frames follow (section 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kind {
    mode: Mode,
    bandwidth: Bandwidth,
    is_stereo: bool,

    /// Samples in one frame.
    samples: u16,
}

impl<'a> Packet<'a> {
    /// The most samples that a packet can last: 120 ms.
    pub const MOST_SAMPLES: u32 = 5760;

    /// The most bytes that a frame can have.
    pub const MOST_BYTES: usize = 1275;

    /// Reads the packet that is all of `bytes`, as containers store it if [`Head::streams`](crate::Head::streams)
    /// is 1.
    ///
    /// With more streams there is one packet for each, and all but the last are written in another way. Nothing in the
    /// bytes tells the two apart, so this may well read such a packet, and give frames that are none.
    ///
    /// # Errors
    ///
    /// [`Error::Short`], [`Error::Uneven`] and [`Error::LargeFrame`] if the sizes don't add up.
    /// [`Packet::samples_of`] may still tell how long the packet would have lasted. It has no answer for the other two,
    /// [`Error::LongPacket`] and an [`Error::Value`] for a packet without frames.
    pub fn read(bytes: &'a [u8]) -> Result<Self, Error> {
        Self::split(bytes, Framing::All).map(|(packet, _)| packet)
    }

    /// Reads the packet that `bytes` start with, and gives what follows it too.
    fn split(bytes: &'a [u8], framing: Framing) -> Result<(Self, &'a [u8]), Error> {
        let (&first, rest) = bytes.split_first().ok_or(Error::Short)?;
        let kind = Kind::read(first);
        Self::samples_of(bytes)?;
        let mut packet = Self {
            kind,
            sizes: [0; MOST_FRAMES],
            count: 1,
            body: rest,
        };
        match first.bitand(0b11) {
            0 => packet.set_same(1, framing)?,
            1 => packet.set_same(2, framing)?,
            2 => packet.set_each(2, framing)?,
            _ => packet.set_counted(framing)?,
        }

        // The body has lost as many bytes at its end as the packet has padding, so what is left over is as long as what
        // follows.
        let total = packet.sizes.iter().copied().map(usize::from).sum();
        let (body, left) = packet.body.split_at_checked(total).ok_or(Error::Short)?;
        packet.body = body;
        Ok((packet, &bytes[bytes.len() - left.len()..]))
    }

    /// How many samples a packet lasts that starts with these bytes. The first two are enough.
    ///
    /// This also holds with several [streams](crate::Head::streams), as the packets of all of them last as long as the
    /// first.
    ///
    /// # Errors
    ///
    /// [`Error::Short`] if there are too few bytes, [`Error::LongPacket`], and [`Error::Value`] for a packet without
    /// frames.
    pub fn samples_of(start: &[u8]) -> Result<u32, Error> {
        let &first = start.first().ok_or(Error::Short)?;
        let count = match first.bitand(0b11) {
            0 => 1,
            1 | 2 => 2,
            _ => start.get(1).ok_or(Error::Short)?.bitand(COUNT),
        };
        let samples = u32::from(Kind::read(first).samples) * u32::from(count);
        match samples {
            0 => Err(Error::Value("number of frames")),
            1..=Self::MOST_SAMPLES => Ok(samples),
            _ => Err(Error::LongPacket(samples)),
        }
    }

    /// Which parts of the codec all of its frames use.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.kind.mode
    }

    /// How high its sound goes.
    #[must_use]
    pub const fn bandwidth(&self) -> Bandwidth {
        self.kind.bandwidth
    }

    /// Whether it was encoded with two channels. This can change from one packet to the next, and says nothing of how
    /// many channels are to be played.
    #[must_use]
    pub const fn is_stereo(&self) -> bool {
        self.kind.is_stereo
    }

    /// How many samples each of its frames lasts: 120, 240, 480, 960, 1920 or 2880.
    #[must_use]
    pub const fn frame_samples(&self) -> u16 {
        self.kind.samples
    }

    /// How many samples all of its frames last.
    #[must_use]
    pub fn samples(&self) -> u32 {
        u32::from(self.kind.samples) * u32::from(self.count)
    }

    /// The bytes of each frame. A frame without any stands for one that was lost, or that the encoder left out because
    /// there was nothing to hear.
    pub fn frames(&self) -> impl ExactSizeIterator<Item = &'a [u8]> + use<'a> {
        let mut rest = self.body;
        let sizes = self.sizes.into_iter().take(self.count.into());
        sizes.map(move |size| {
            let (frame, after) = rest.split_at(size.into());
            rest = after;
            frame
        })
    }

    /// For a packet that says how many frames it has, and whether there is padding after them (section 3.2.5).
    fn set_counted(&mut self, framing: Framing) -> Result<(), Error> {
        let flags = self.byte()?;
        let count = flags.bitand(COUNT);
        if flags.bitand(IS_PADDED) != 0 {
            self.cut_padding()?;
        }
        if flags.bitand(HAS_SIZES) != 0 {
            self.set_each(count, framing)
        } else {
            self.set_same(count, framing)
        }
    }

    /// The bytes that say how much padding there is, and the padding itself. A byte of 255 means 254, and that there is
    /// one more such byte.
    fn cut_padding(&mut self) -> Result<(), Error> {
        loop {
            let size = self.byte()?;
            let padding = usize::from(size.min(254));
            let kept = self.body.len().checked_sub(padding);
            self.body = &self.body[..kept.ok_or(Error::Short)?];
            if size < 255 {
                return Ok(());
            }
        }
    }

    /// For this many frames of the same size. Unless the packet has it, they share out what is left.
    fn set_same(&mut self, count: u8, framing: Framing) -> Result<(), Error> {
        let number = usize::from(count);
        let size = match framing {
            Framing::Delimited => self.size()?,
            Framing::All if self.body.len().is_multiple_of(number) => {
                frame_size(self.body.len() / number)?
            }
            Framing::All => return Err(Error::Uneven),
        };
        self.sizes[..number].fill(size);
        self.count = count;
        Ok(())
    }

    /// For this many frames of which each has its size in front. The last may have none, and then takes what is left.
    fn set_each(&mut self, count: u8, framing: Framing) -> Result<(), Error> {
        let last = usize::from(count) - 1;
        let mut total = 0;
        for index in 0..last {
            let size = self.size()?;
            self.sizes[index] = size;
            total += usize::from(size);
        }
        self.sizes[last] = match framing {
            Framing::Delimited => self.size()?,
            Framing::All => frame_size(self.body.len().checked_sub(total).ok_or(Error::Short)?)?,
        };
        self.count = count;
        Ok(())
    }

    /// Takes the size of a frame (section 3.2.1).
    fn size(&mut self) -> Result<u16, Error> {
        let first = self.byte()?;
        if first < 252 {
            return Ok(first.into());
        }
        let second = self.byte()?;
        Ok(u16::from(second) * 4 + u16::from(first))
    }

    /// Takes the next byte.
    fn byte(&mut self) -> Result<u8, Error> {
        let (&byte, rest) = self.body.split_first().ok_or(Error::Short)?;
        self.body = rest;
        Ok(byte)
    }
}

impl<'a> Packets<'a> {
    /// Those of this many streams.
    pub(crate) const fn new(bytes: &'a [u8], streams: usize) -> Self {
        Self {
            rest: bytes,
            left: streams,
        }
    }

    /// How many samples all of them last, once each was read.
    pub(crate) fn samples(self) -> Result<u32, Error> {
        let samples = Packet::samples_of(self.rest)?;
        for packet in self {
            if packet?.samples() != samples {
                return Err(Error::UnequalPackets);
            }
        }
        Ok(samples)
    }
}

impl<'a> Iterator for Packets<'a> {
    type Item = Result<Packet<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        let framing = if self.left == 0 {
            Framing::All
        } else {
            Framing::Delimited
        };
        let packet = Packet::split(self.rest, framing);
        // Where a bad one ends is unknown.
        self.rest = packet.map_or(&[], |(_, rest)| rest);
        Some(packet.map(|(packet, _)| packet))
    }
}

/// So many of the shortest frames last as long as a packet can.
const MOST_FRAMES: usize = 48;

/// The bits of the second byte that say how many frames there are, if there is such a byte.
const COUNT: u8 = 0x3F;

/// Set in the same byte if there is padding.
const IS_PADDED: u8 = 0x40;

/// Set in the same byte if frames differ in size.
const HAS_SIZES: u8 = 0x80;

/// The size of a frame that nothing states, but that follows from that of the packet.
fn frame_size(size: usize) -> Result<u16, Error> {
    u16::try_from(size)
        .ok()
        .filter(|&size| usize::from(size) <= Packet::MOST_BYTES)
        .ok_or(Error::LargeFrame(size))
}

impl Kind {
    /// Table 2 of section 3.1.
    fn read(first: u8) -> Self {
        let config = first.shr(3_u32);
        let length = usize::from(config % 4);
        let (mode, bandwidth, samples) = match config {
            0..4 => (Mode::Silk, Bandwidth::Narrow, SILK[length]),
            4..8 => (Mode::Silk, Bandwidth::Medium, SILK[length]),
            8..12 => (Mode::Silk, Bandwidth::Wide, SILK[length]),
            12..14 => (Mode::Hybrid, Bandwidth::SuperWide, SILK[length]),
            14..16 => (Mode::Hybrid, Bandwidth::Full, SILK[length - 2]),
            16..20 => (Mode::Celt, Bandwidth::Narrow, CELT[length]),
            20..24 => (Mode::Celt, Bandwidth::Wide, CELT[length]),
            24..28 => (Mode::Celt, Bandwidth::SuperWide, CELT[length]),
            _ => (Mode::Celt, Bandwidth::Full, CELT[length]),
        };
        Self {
            mode,
            bandwidth,
            is_stereo: first.bitand(0b100) != 0,
            samples,
        }
    }
}

/// Samples in a frame of 10, 20, 40 and 60 ms. Hybrid ones only come in the first two.
const SILK: [u16; 4] = [480, 960, 1920, 2880];

/// Samples in a frame of 2.5, 5, 10 and 20 ms.
const CELT: [u16; 4] = [120, 240, 480, 960];
