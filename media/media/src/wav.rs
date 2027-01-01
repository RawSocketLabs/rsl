//! Reading everything in a WAV file but its samples.

use std::ops::{BitXorAssign, Range};

use media_types::{Clock, Packing, Span};
use media_wav::{
    Code, DataChunk, DataLength, Error, ErrorKind as Wrong, Event, FormatChunk, Reader, Signature,
    Step,
};

use crate::input::Input;
use crate::note::Notes;
use crate::{Codec, Coverage, ErrorKind, Fault, Kind, Length, Note, Setup, Sound, Track};

/// A WAV file as it is stored, but for the samples.
///
/// Its other chunks are only named, in [`Source::notes`](crate::Source::notes).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Wav {
    /// Which kind of WAV it is.
    pub signature: Signature,

    /// What it says about its samples.
    pub format: FormatChunk,

    /// Where those are. `None` if the file ends before them or is damaged there.
    ///
    /// [`DataChunk::length`] says how it is known how many there are, as not every file states that, or right.
    pub data: Option<DataChunk>,
}

impl Wav {
    /// The chunk that says how many samples there are.
    const FACT: Code = Code(*b"fact");

    /// In which order the bytes of a GUID are written out, with a dash between its parts.
    const GUID: [&[usize]; 5] = [
        &[3, 2, 1, 0],
        &[5, 4],
        &[7, 6],
        &[8, 9],
        &[10, 11, 12, 13, 14, 15],
    ];

    /// Whether these first bytes of a file can be those of one.
    pub(crate) fn may_start_with(start: &[u8]) -> bool {
        Reader::may_start_with(start)
    }

    /// Goes from chunk to chunk, past the samples.
    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut reader = Reader::new(input.len);
        let (mut signature, mut format, mut data) = (None, None, None);
        // How many bytes a sample has, once that is known.
        let mut align = None;
        let mut fact = None;
        let end = loop {
            let event = match reader.read(input.at, &input.bytes) {
                Ok(Step::Event(event)) => event,
                Ok(Step::Need(range)) => {
                    input.get(range)?;
                    continue;
                }
                Ok(Step::Done) => break None,
                Err(error) => break Some(error),
            };
            match event {
                Event::Header(kind) => signature = Some(kind),
                Event::Format(chunk) => {
                    align = Self::align_of(&chunk);
                    Self::check_format(&chunk, notes);
                    format = Some(chunk);
                }
                Event::Data(chunk) => {
                    Self::check(&chunk, align, input, notes)?;
                    data = Some(chunk);
                }
                Event::Chunk(chunk) => {
                    if chunk.code == Self::FACT && fact.is_none() {
                        fact = Some(chunk.at);
                    } else if !chunk.code.is_filler() {
                        notes.not_read(chunk.code.to_string(), chunk.at);
                    }
                }
                Event::Damaged(error) => notes.damaged(error.into()),
                Event::Trailing(at) => notes.push(Note::Trailing { at }),
                _ => {}
            }
        };
        if matches!(&end, Some(error) if error.kind == Wrong::NotWav) {
            return Err(ErrorKind::UnknownFormat);
        }
        // Where all samples have the same size, that of all of them says how many there are.
        if let Some(at) = fact.filter(|_| align.is_none()) {
            notes.not_read(Self::FACT.to_string(), at);
        }
        let end = end.map(Into::into);
        let (Some(signature), Some(format)) = (signature, format) else {
            return Err(ErrorKind::without_tracks(end, false, notes));
        };
        let stored = Self {
            signature,
            format,
            data,
        };
        Ok((stored, end.map_or(Coverage::Whole, Coverage::Stopped)))
    }

    /// Notes if it can't be true, so that nothing is known of how the samples are stored or of how long they last.
    fn check_format(format: &FormatChunk, notes: &mut Notes) {
        if format.rate == 0 || Self::has_wrong_align(format) {
            let kind = Wrong::BadValue(Code::FMT);
            let at = format.at;
            notes.damaged(Error { at, kind }.into());
        }
    }

    /// Notes what is wrong with the samples as a whole. Each has `align` bytes.
    fn check(
        data: &DataChunk,
        align: Option<u16>,
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(), ErrorKind> {
        let Range { start, end } = data.body;
        let align = align.map_or(1, u64::from);
        let left = (end - start) % align;
        match data.length {
            DataLength::Short { missing } => notes.push(Note::CutShort { missing }),
            _ if left == 0 => {}
            DataLength::Open => {
                // sox makes an odd size even with a zero, in a pipe too. ffmpeg only does it in a file.
                let is_pad = left == 1 && end % 2 == 0 && input.get(end - 1..end)? == [0];
                if !is_pad {
                    let missing = align - left;
                    notes.push(Note::CutShort { missing });
                }
            }
            // Any that ends where it says so has only whole ones.
            _ => {
                let kind = Wrong::BadValue(Code::DATA);
                notes.damaged(Error { at: data.at, kind }.into());
            }
        }
        Ok(())
    }

    /// Whether a sample of every channel can't have the size that the file says, as it is not that of its bits.
    pub(crate) fn has_wrong_align(format: &FormatChunk) -> bool {
        let bits = match Self::codec_of(format) {
            Codec::Pcm => format.bits.unwrap_or(0),
            Codec::ALaw | Codec::MuLaw => 8,
            _ => return false,
        };
        let align = u32::from(format.channels) * u32::from(bits.div_ceil(8));
        align == 0 || align != u32::from(format.block_align)
    }

    /// How many bytes a sample of every channel takes. `None` for compressed sound, or if the file is wrong about it.
    fn align_of(format: &FormatChunk) -> Option<u16> {
        let is_raw = matches!(
            Self::codec_of(format),
            Codec::Pcm | Codec::ALaw | Codec::MuLaw
        );
        let is_known = is_raw && !Self::has_wrong_align(format);
        is_known.then_some(format.block_align)
    }

    fn codec_of(format: &FormatChunk) -> Codec {
        format.codec().map_or(Codec::Other, Codec::of_wav)
    }

    /// How many samples there are of every channel. If the last is not whole, it does not count. `None` if that is not
    /// known, or there is nothing where they should be.
    pub(crate) fn samples(&self) -> Option<u64> {
        let align = Self::align_of(&self.format)?;
        let body = &self.data.as_ref()?.body;
        Some((body.end - body.start) / u64::from(align))
    }

    /// Which speakers the channels are for, if the file says that.
    ///
    /// If it names too many, the last of them count for nothing. That is Microsoft's rule for this header.
    pub(crate) fn speakers(&self) -> Option<u32> {
        let mut speakers = self.format.speakers()?;
        while speakers.count_ones() > self.format.channels.into() {
            speakers.bitxor_assign(speakers.isolate_highest_one());
        }
        Some(speakers)
    }

    /// Whether anything that a new file would have may be missing or wrong because of this.
    pub(crate) fn is_damage(note: &Note) -> bool {
        // A missing byte between two chunks is only untidy.
        let is_untidy =
            |fault: &Fault| matches!(fault, Fault::Wav(error) if error.kind == Wrong::Unpadded);
        match note {
            Note::Damaged(fault) => !is_untidy(fault),
            // Nothing says what is left out there.
            Note::More { .. } => true,
            _ => false,
        }
    }

    /// The only track.
    pub(crate) fn describe(&self) -> Track {
        let format = &self.format;
        let codec = Self::codec_of(format);
        let bits = || {
            let stated = format.bits.filter(|&bits| bits > 0);
            format.valid_bits().map(u32::from).or(stated.map(u32::from))
        };
        let samples = self.samples().filter(|_| format.rate > 0);
        let length = samples.map(|samples| Span::new(samples, Clock::per_second(format.rate)));
        Track {
            index: 0,
            kind: Kind::Audio,
            setups: vec![Setup {
                codec,
                stored_name: self.stored_name(),
                codec_string: None,
                packing: Packing::Whole,
                external: false,
                picture: None,
                sound: Some(Sound {
                    rate: (format.rate > 0).then(|| format.rate.into()),
                    channels: format.channels.into(),
                    bits: bits().filter(|_| codec == Codec::Pcm),
                }),
            }],
            language: None,
            name: None,
            start: None,
            length: length.map(Length::Counted),
            frame_rate: None,
        }
    }

    /// The number of the codec, or its GUID if that stands for no number.
    fn stored_name(&self) -> String {
        let format = &self.format;
        match (format.codec(), format.extension) {
            (None, Some(extension)) => {
                let digits = |at: &usize| format!("{:02X}", extension.guid[*at]);
                let parts = Self::GUID.map(|part| part.iter().map(digits).collect::<String>());
                parts.join("-")
            }
            (codec, _) => format!("0x{:04X}", codec.unwrap_or(format.tag)),
        }
    }
}
