//! Headers of whole streams, which have to be what a second reader makes of them.

use std::sync::Arc;

use media_av1::{Again, Frame, Header, Headers, Units};

/// Streams that break no rule. The README next to them says what is in them.
pub(crate) const RANDOM: &[u8] = include_bytes!("../clips/random.obu");

/// Streams in which some headers do.
pub(crate) const BROKEN: &[u8] = include_bytes!("../clips/broken.obu");

/// What the headers say, a line for each, as `examples/headers.rs` prints it.
fn lines(stream: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut headers = Headers::new();
    let mut last = None;
    for unit in Units::new(stream) {
        let unit = unit.unwrap();
        let header = headers.read(&unit);
        let sequence = headers.sequence().cloned();
        if let Some(sequence) = &sequence
            && last
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, sequence))
        {
            lines.push(format!("{sequence:?}"));
        }
        last = sequence;
        match header {
            Ok(Some(Header::New(frame))) => lines.push(short(&frame)),
            Ok(Some(Header::Again(again))) => lines.push(short_again(&again)),
            Ok(_) => {}
            Err(_) => lines.push(format!("{:?}: error", unit.kind)),
        }
    }
    lines
}

/// The sequence is on a line of its own already.
fn short(frame: &Frame) -> String {
    format!("{frame:?}").replace(&format!("{:?}", frame.sequence), "..")
}

fn short_again(again: &Again) -> String {
    format!("{again:?}").replace(&format!("{:?}", again.frame), "..")
}

/// CRC-32, as in Python's `zlib.crc32`.
pub(crate) fn checksum(bytes: impl Iterator<Item = u8>) -> u32 {
    !bytes.fold(!0, |mut sum, byte| {
        sum ^= u32::from(byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ (0xEDB8_8320 * (sum & 1));
        }
        sum
    })
}

/// `media/scripts/av1check.py` shows where a stream starts to differ.
#[track_caller]
fn check(stream: &[u8], count: usize, errors: usize, sum: u32) {
    let lines = lines(stream);
    let wrong = lines.iter().filter(|line| line.ends_with(": error"));
    assert_eq!((lines.len(), wrong.count()), (count, errors));
    let bytes = lines.iter().flat_map(|line| line.bytes().chain(*b"\n"));
    assert_eq!(checksum(bytes), sum);
}

#[test]
fn headers_that_use_everything_are_read() {
    check(RANDOM, 520, 0, 0xC367_1896);
}

#[test]
fn headers_that_break_rules_are_refused_and_the_others_read() {
    check(BROKEN, 416, 98, 0xA384_E09A);
}
