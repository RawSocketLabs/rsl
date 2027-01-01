//! Exercise message boundaries independently of transport chunking.
#![cfg(feature = "json")]
use codec::json::{self, Buffered, Encode, EncodeError, Encoder, ErrorKind, Progress};

#[test]
fn boundaries_and_eof() {
    let frame = br#"["x\"y","[}","\u0041"]"#;
    let expected = vec!["x\"y".to_owned(), "[}".to_owned(), "A".to_owned()];
    for split in 0..=frame.len() {
        let mut b = Buffered::default();
        b.feed(&frame[..split]).unwrap();
        if split < frame.len() {
            assert!(b.try_next::<Vec<String>>().unwrap().is_none());
        }
        b.feed(&frame[split..]).unwrap();
        b.end_input();
        assert_eq!(b.try_next::<Vec<String>>().unwrap(), Some(expected.clone()));
        assert_eq!(b.detailed::<u8>().unwrap(), Progress::End);
        assert!(b.feed(b"x").is_err());
    }
    let mut b = Buffered::default();
    b.feed(b"1").unwrap();
    assert_eq!(b.try_next::<u32>().unwrap(), None);
    b.feed(b"2 34").unwrap();
    assert_eq!(b.try_next::<u32>().unwrap(), Some(12));
    assert_eq!(b.try_next::<u32>().unwrap(), None);
    b.end_input();
    assert_eq!(b.try_next::<u32>().unwrap(), Some(34));
    let (one, rest) = json::decode_prefix::<Vec<u8>>(b"[1][2]").unwrap();
    assert_eq!(one, [1]);
    assert_eq!(rest, b"[2]");
}

#[test]
fn byte_feeds_and_terminal_failures() {
    let mut b = Buffered::default();
    let message = format!("\"{}\"", r"\n".repeat(8192));
    for (i, byte) in message.as_bytes().iter().enumerate() {
        b.feed(&[*byte]).unwrap();
        let next = b.try_next::<String>().unwrap();
        if i + 1 == message.len() {
            assert_eq!(next.unwrap().len(), 8192);
        } else {
            assert!(next.is_none());
        }
    }
    b.feed(b" [1] [2").unwrap();
    b.end_input();
    assert_eq!(b.try_next::<Vec<u8>>().unwrap(), Some(vec![1]));
    let first = b.try_next::<Vec<u8>>().unwrap_err();
    assert_eq!(first.kind, ErrorKind::Eof);
    assert_eq!(b.try_next::<Vec<u8>>().unwrap_err(), first);
    let mut b = Buffered::new(json::Limits {
        input_bytes: 4,
        ..Default::default()
    });
    b.feed(b"t").unwrap();
    assert_eq!(b.detailed::<bool>().unwrap(), Progress::Need(3));
    assert!(b.feed(b"rue!!").is_err());
    b.feed(b"rue").unwrap();
    assert_eq!(b.try_next::<bool>().unwrap(), Some(true));
}

struct Late;
impl Encode for Late {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.array(|a| {
            a.element(&7u8)?;
            Err(EncodeError::Invalid("late"))
        })
    }
}

#[test]
fn slice_is_atomic() {
    let mut dest = [99; 4];
    assert!(json::encode_slice(&Late, &mut dest).is_err());
    assert_eq!(dest, [99; 4]);
    assert_eq!(
        json::encode_slice(&"abc", &mut dest),
        Err(EncodeError::BufferTooSmall { needed: 5 })
    );
    assert_eq!(dest, [99; 4]);
    assert_eq!(json::encode_slice(&123u8, &mut dest).unwrap(), 3);
    assert_eq!(&dest, b"123c");
}

#[cfg(feature = "std")]
#[test]
fn writer_commits_partial_bytes() {
    let mut dest = Vec::new();
    assert!(json::encode_writer(&Late, &mut dest).is_err());
    assert_eq!(dest, b"[7");
    let mut tiny = [0; 2];
    let mut slice = &mut tiny[..];
    assert!(matches!(
        json::encode_writer(&"abc", &mut slice),
        Err(EncodeError::Write(_))
    ));
    assert_eq!(&tiny, b"\"a");
}

#[test]
fn scratch_stops_before_invalid_suffix() {
    let mut scratch = [0; 2];
    assert_eq!(
        json::decode_in::<&str>(br#""A\u0026B\x""#, &mut scratch)
            .unwrap_err()
            .kind,
        ErrorKind::ScratchTooSmall { needed_at_least: 3 }
    );
    assert_eq!(
        json::decode_in::<Vec<&str>>(br#"["\n","\t"]"#, &mut scratch).unwrap(),
        ["\n", "\t"]
    );
}

#[test]
fn lookahead_and_null_replay() {
    let mut b = Buffered::new(json::Limits {
        input_bytes: 2,
        ..Default::default()
    });
    b.feed(b"12").unwrap();
    assert_eq!(b.try_next::<u8>().unwrap(), None);
    b.feed(b" ").unwrap();
    assert_eq!(b.try_next::<u8>().unwrap(), Some(12));
    b.feed(b"3").unwrap();
    b.end_input();
    assert_eq!(b.try_next::<u8>().unwrap(), Some(3));
    let null = json::capture::<()>(b" null ").unwrap();
    assert!(json::encode(&Some(null)).is_err());
}

#[cfg(feature = "derive")]
#[test]
fn borrowed_lifetime_and_optional_member() {
    #[codec::codec(json)]
    struct Label<'de> {
        name: &'de str,
    }
    #[codec::codec(json)]
    enum Patch {
        /// Optional update.
        Change {
            /// Missing by default.
            value: Option<u8>,
        },
        /// Declared lossy fallback.
        #[unknown(discard)]
        Other,
    }
    let v: Label = json::decode(br#"{"name":"x"}"#).unwrap();
    assert_eq!(v.name, "x");
    let data = br#"{"type":"Change","data":{}}"#;
    let patch: Patch = json::decode(data).unwrap();
    assert_eq!(json::encode(&patch).unwrap(), data);
    let other: Patch = json::decode(br#"{"type":"New","data":0}"#).unwrap();
    assert!(matches!(other, Patch::Other));
    assert!(json::encode(&other).is_err());
}
