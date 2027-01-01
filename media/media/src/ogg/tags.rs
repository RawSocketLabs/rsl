//! Validate the mandatory Opus comment packet without collecting the strings.

use media_types::Payload;

use crate::ErrorKind;
use crate::input::Input;

/// Progress through the vendor string and the list of user comments.
pub(super) struct Tags {
    /// Bytes left in the packet, including all pieces still to come.
    remaining: u64,

    /// Bytes left in the current UTF-8 string. Zero between fields.
    text: u64,

    /// Strings after this one, unknown until the vendor is complete.
    comments: Option<u32>,
}

impl Tags {
    /// RFC 7845 allows a reader to reject larger comment headers.
    const MOST: u64 = 120 << 20;

    /// Read one Ogg piece at a time. The first either holds the entire
    /// packet or has at least one full 255-byte segment.
    //~ models rfc7845#5.2
    pub(super) fn check(input: &mut Input<'_>, packet: &Payload) -> Result<(), ErrorKind> {
        let size = packet.stored_len();
        if !(16..=Self::MOST).contains(&size) {
            return Err(ErrorKind::OpusTags);
        }
        let mut pieces = packet.ranges();
        let first = input.get(pieces.next().ok_or(ErrorKind::OpusTags)?)?;
        let (vendor, text) = first
            .strip_prefix(b"OpusTags")
            .and_then(<[u8]>::split_first_chunk)
            .ok_or(ErrorKind::OpusTags)?;
        let mut tags = Self {
            remaining: size - 12,
            text: u64::from(u32::from_le_bytes(*vendor)),
            comments: None,
        };
        if tags.text > tags.remaining - 4 {
            return Err(ErrorKind::OpusTags);
        }
        let keep = tags.consume(text)?;
        if tags.done() {
            return Ok(());
        }

        // Only an incomplete code point or length word crosses a boundary.
        // The rest of the buffer holds at most one page of packet data.
        let mut buffer = text[text.len() - keep..].to_vec();
        for range in pieces {
            buffer.extend_from_slice(input.get(range)?);
            let keep = tags.consume(&buffer)?;
            if tags.done() {
                return Ok(());
            }
            let start = buffer.len() - keep;
            buffer.copy_within(start.., 0);
            buffer.truncate(keep);
        }
        Err(ErrorKind::OpusTags)
    }

    /// Bytes after the last declared string can be arbitrary binary data.
    fn done(&self) -> bool {
        self.comments == Some(0) && self.text == 0
    }

    /// Return how many bytes at the end need the next piece.
    fn consume(&mut self, mut bytes: &[u8]) -> Result<usize, ErrorKind> {
        while !bytes.is_empty() && !self.done() {
            if self.text == 0 {
                let Some((word, rest)) = bytes.split_first_chunk() else {
                    break;
                };
                let value = u32::from_le_bytes(*word);
                self.remaining -= 4;
                bytes = rest;
                if let Some(count) = self.comments {
                    self.text = u64::from(value);
                    if self.text > self.remaining {
                        return Err(ErrorKind::OpusTags);
                    }
                    self.comments = Some(count - 1);
                } else {
                    if u64::from(value) > self.remaining / 4 {
                        return Err(ErrorKind::OpusTags);
                    }
                    self.comments = Some(value);
                }
                continue;
            }

            let size = bytes
                .len()
                .min(usize::try_from(self.text).unwrap_or(usize::MAX));
            let valid = match str::from_utf8(&bytes[..size]) {
                Ok(_) => size,
                Err(error) if error.error_len().is_none() && (size as u64) < self.text => {
                    error.valid_up_to()
                }
                Err(_) => return Err(ErrorKind::OpusTags),
            };
            self.text -= valid as u64;
            self.remaining -= valid as u64;
            bytes = &bytes[valid..];
            if valid < size {
                break;
            }
        }
        Ok(bytes.len())
    }
}
