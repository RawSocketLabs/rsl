//! Exercise the public API as a handwritten publisher and an untrusted reader.
#![cfg(feature = "json")]

use codec::json::{
    self, Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, ErrorKind, Limits, Resource,
};
use std::borrow::Cow;

/// First published shape, with a handwritten missing-field default.
#[derive(Debug, PartialEq)]
struct Event {
    /// Required identifier.
    id: u64,

    /// Always emitted, even when defaulted.
    retries: u32,
}

impl Encode for Event {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.object(|o| {
            o.field("id", &self.id)?;
            o.field("retries", &self.retries)
        })
    }
}

impl<'de> Decode<'de> for Event {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.object(|o| {
            let mut id = None;
            let mut retries = 3;
            o.each(|key, value| {
                match key {
                    "id" => id = Some(u64::decode(value)?),
                    "retries" => retries = u32::decode(value)?,
                    _ => value.skip()?,
                }
                Ok(())
            })?;
            Ok(Self {
                id: id.ok_or_else(|| o.missing("id"))?,
                retries,
            })
        })
    }
}

#[test]
fn handwritten_event() {
    let event = json::decode::<Event>(br#" {"id":7} "#).unwrap();
    assert_eq!(event, Event { id: 7, retries: 3 });
    let mut bytes = vec![42];
    json::encode_into(&event, &mut bytes).unwrap();
    assert_eq!(bytes, br#"*{"id":7,"retries":3}"#);
    assert_eq!(json::decode::<Event>(&bytes[1..]).unwrap(), event);
    let reordered = br#"{"retries":0,"extra":[{"id":9},-0.7e+20,null,true,false],"\u0069d":7}"#;
    assert_eq!(
        json::decode::<Event>(reordered).unwrap(),
        Event { id: 7, retries: 0 }
    );
    assert_eq!(
        json::decode::<Event>(b"{}").unwrap_err().kind,
        ErrorKind::MissingField("id")
    );
    assert!(json::decode::<Event>(br#"{"id":7,"retries":null}"#).is_err());
}

#[test]
fn duplicate_names_are_local_and_compared_after_unescaping() {
    for input in [
        r#"{"id":7,"\u0069d":0}"#,
        r#"{"id":7,"extra":[{"id":1,"\u0069d":2}]}"#,
    ] {
        let err = json::decode::<Event>(input.as_bytes()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::DuplicateKey);
        assert_eq!(err.offset, input.find(r#""\u0069d""#).unwrap());
    }
}

#[test]
fn exact_unsigned_values() {
    assert_eq!(json::decode::<u8>(b" \t255\r\n").unwrap(), 255);
    assert_eq!(
        json::decode::<u8>(b"256").unwrap_err().kind,
        ErrorKind::Overflow
    );
    assert_eq!(
        json::decode::<u128>(&json::encode(&u128::MAX).unwrap()).unwrap(),
        u128::MAX
    );
    assert_eq!(
        json::decode::<u128>(b"340282366920938463463374607431768211456")
            .unwrap_err()
            .kind,
        ErrorKind::Overflow
    );
    for bad in ["", "-1", "01", "+1", "0.0", "1E3", "7 8", "7\u{a0}"] {
        assert!(json::decode::<u32>(bad.as_bytes()).is_err(), "{bad}");
    }
    assert_eq!(
        json::decode::<u32>(b"7 8").unwrap_err(),
        DecodeError {
            kind: ErrorKind::Trailing,
            offset: 2
        }
    );
}

#[test]
fn unicode_and_borrowing() {
    let bytes = br#"["plain","second"]"#;
    let words = json::decode::<Vec<&str>>(bytes).unwrap();
    assert_eq!(words[0].as_ptr(), bytes[2..].as_ptr());
    let escaped = br#""\uD83D\uDE00\/\b\f\n\r\t\\\"""#;
    assert_eq!(
        json::decode::<&str>(escaped).unwrap_err().kind,
        ErrorKind::NeedsUnescape
    );
    let text = json::decode::<Cow<'_, str>>(escaped).unwrap();
    assert!(matches!(text, Cow::Owned(_)));
    assert_eq!(text, "😀/\x08\x0c\n\r\t\\\"");
    for s in [&*text, "\0\u{1f}é中", "", "text"] {
        let encoded = json::encode(s).unwrap();
        assert_eq!(serde_json::from_slice::<String>(&encoded).unwrap(), s);
        assert_eq!(
            json::decode::<String>(&serde_json::to_vec(s).unwrap()).unwrap(),
            s
        );
    }
    assert!(json::decode::<String>(b"\"\xff\"").is_err());
}

/// Exercise validation without retaining a tree.
#[derive(Debug)]
struct Discard;
impl<'de> Decode<'de> for Discard {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.skip()?;
        Ok(Self)
    }
}

#[test]
fn skips_validate_full_grammar() {
    for bad in [
        r#""\x""#,
        r#""\u123""#,
        r#""\ud800""#,
        r#""\ud800\u0041""#,
        r#""\udfff""#,
        "\"\n\"",
        "[1,]",
        "[1 2]",
        "[,1]",
        "[}",
        "{x:1}",
        r#"{"x":0,}"#,
        r#"{"x" 3}"#,
        "tru",
        "false0",
        "nUll",
        "01",
        "-",
        "+.1",
        "1.",
        "1e+",
        "-01",
        "1e",
        "[1e-]",
    ] {
        let msg = format!(r#"{{"id":7,"extra":{bad}}}"#);
        assert!(json::decode::<Event>(msg.as_bytes()).is_err(), "{bad}");
    }
    let valid = br#"{"a":[-0,1.25,-1E-20,null,true,false,{"q":"\u00ef"}]}"#;
    for n in 0..valid.len() {
        assert!(json::decode::<Discard>(&valid[..n]).is_err(), "{n}");
    }
    json::decode::<Discard>(valid).unwrap();
    json::decode::<Discard>(b"1e123456789").unwrap();
}

#[test]
fn limits_cover_skips_and_release_closed_objects() {
    let input = br#"{"a":[{"b":"\u00e9"},{"c":null}]}"#;
    let limits = Limits {
        input_bytes: input.len(),
        values: 6,
        depth: 3,
        members: 1,
        elements: 2,
        string_bytes: 2,
        key_bytes: 1,
        active_keys: 2,
    };
    limits.decode::<Discard>(input).unwrap();
    for (lower, resource, bound) in [
        (
            Limits {
                input_bytes: input.len() - 1,
                ..limits
            },
            Resource::InputBytes,
            input.len() - 1,
        ),
        (
            Limits {
                values: 5,
                ..limits
            },
            Resource::Values,
            5,
        ),
        (Limits { depth: 2, ..limits }, Resource::Depth, 2),
        (
            Limits {
                members: 0,
                ..limits
            },
            Resource::Members,
            0,
        ),
        (
            Limits {
                elements: 1,
                ..limits
            },
            Resource::Elements,
            1,
        ),
        (
            Limits {
                string_bytes: 1,
                ..limits
            },
            Resource::StringBytes,
            1,
        ),
        (
            Limits {
                key_bytes: 0,
                ..limits
            },
            Resource::KeyBytes,
            0,
        ),
        (
            Limits {
                active_keys: 1,
                ..limits
            },
            Resource::ActiveKeys,
            1,
        ),
    ] {
        assert_eq!(
            lower.decode::<Discard>(input).unwrap_err().kind,
            ErrorKind::Limit(resource, bound)
        );
    }
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    assert_eq!(
        Limits {
            depth: usize::MAX,
            ..Limits::default()
        }
        .decode::<Discard>(deep.as_bytes())
        .unwrap_err()
        .kind,
        ErrorKind::Limit(Resource::Depth, 64)
    );
}

/// Deliberately ignore a failed child operation or leave a scope unfinished.
#[derive(Debug)]
struct Unchecked;
impl<'de> Decode<'de> for Unchecked {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.array(|a| {
            let _ = a.next_element::<u8>();
            Ok(Self)
        })
    }
}
impl Encode for Unchecked {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.object(|o| {
            o.field("ok", &true)?;
            let _ = o.field("bad", &Fails);
            Ok(())
        })
    }
}

/// Reject a value after emitting bytes.
struct Fails;
impl Encode for Fails {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.unsigned(7)?;
        Err(EncodeError::Invalid("late"))
    }
}

/// Report success without using the given slot.
#[derive(Debug)]
struct Empty;
impl Encode for Empty {
    fn encode(&self, _: Encoder<'_>) -> Result<(), EncodeError> {
        Ok(())
    }
}
impl<'de> Decode<'de> for Empty {
    fn decode(_: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        Ok(Self)
    }
}

#[test]
fn ignored_errors_and_incomplete_values_cannot_commit() {
    assert_eq!(
        json::decode::<Unchecked>(b"[256]").unwrap_err(),
        DecodeError {
            kind: ErrorKind::Overflow,
            offset: 1
        }
    );
    assert_eq!(
        json::decode::<Unchecked>(b"[1,2]").unwrap_err().kind,
        ErrorKind::Incomplete
    );
    assert_eq!(
        json::decode::<Empty>(b"7").unwrap_err().kind,
        ErrorKind::Incomplete
    );
    let mut bytes = vec![1, 2];
    assert_eq!(
        json::encode_into(&Unchecked, &mut bytes),
        Err(EncodeError::Invalid("late"))
    );
    assert_eq!(bytes, [1, 2]);
    assert_eq!(
        json::encode_into(&vec![Empty], &mut bytes),
        Err(EncodeError::Incomplete)
    );
    assert_eq!(bytes, [1, 2]);
}

/// Ignore traversal errors to verify that the enclosing object still fails.
#[derive(Debug)]
struct IgnoredObject;

impl<'de> Decode<'de> for IgnoredObject {
    fn decode(input: Decoder<'de, '_>) -> Result<Self, DecodeError> {
        input.object(|o| {
            let _ = o.each(|key, value| {
                if key == "unused" {
                    Ok(())
                } else {
                    value.skip()
                }
            });
            Ok(Self)
        })
    }
}

impl Encode for IgnoredObject {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        out.object(|o| {
            o.field("id", &7_u32)?;
            let _ = o.field("id", &8_u32);
            Ok(())
        })
    }
}

#[test]
fn object_errors_survive_ignored_results() {
    for (input, kind) in [
        (r#"{"unused":1}"#, ErrorKind::Incomplete),
        (r#"{"id":1,"id":2}"#, ErrorKind::DuplicateKey),
        (r#"{"bad":true,}"#, ErrorKind::Syntax),
    ] {
        assert_eq!(
            json::decode::<IgnoredObject>(input.as_bytes())
                .unwrap_err()
                .kind,
            kind
        );
    }
    let mut out = vec![9];
    assert_eq!(
        json::encode_into(&IgnoredObject, &mut out),
        Err(EncodeError::DuplicateKey)
    );
    assert_eq!(out, [9]);
}

/// A computed object chain with no intermediate allocation.
struct Nested(u8);
impl Encode for Nested {
    fn encode(&self, out: Encoder<'_>) -> Result<(), EncodeError> {
        if self.0 == 0 {
            out.null()
        } else {
            out.object(|o| o.field("next", &Self(self.0 - 1)))
        }
    }
}

#[test]
fn object_depth_boundary() {
    let mut bytes = json::encode(&Nested(64)).unwrap();
    json::decode::<Discard>(&bytes).unwrap();
    assert_eq!(
        json::encode_into(&Nested(65), &mut bytes),
        Err(EncodeError::Depth)
    );
    json::decode::<Discard>(&bytes).unwrap();
}

#[test]
fn type_mismatch_is_distinct_from_invalid_syntax() {
    for (error, expected) in [
        (json::decode::<bool>(b"null").unwrap_err(), "boolean"),
        (
            json::decode::<u32>(b"true").unwrap_err(),
            "unsigned integer",
        ),
        (json::decode::<String>(b"3").unwrap_err(), "string"),
        (json::decode::<()>(b"[]").unwrap_err(), "null"),
        (json::decode::<Vec<u8>>(b"{}").unwrap_err(), "array"),
        (json::decode::<Event>(b"[]").unwrap_err(), "object"),
    ] {
        assert_eq!(error.kind, ErrorKind::Expected(expected));
    }
    assert_eq!(
        json::decode::<bool>(b"trXe").unwrap_err().kind,
        ErrorKind::Syntax
    );
}

#[cfg(feature = "derive")]
mod generated {
    use codec::{codec, json};

    /// A null payload still selects one variant.
    #[codec(json, external)]
    #[derive(Debug, PartialEq)]
    enum Choice {
        /// Default key comes from the Rust variant.
        Number(Option<u32>),

        /// Wire key independent of the variant name.
        #[variant(tag = "flag")]
        Flag(bool),
    }

    #[test]
    fn external_keys_select_exactly_one_payload() {
        let value = json::decode::<Choice>(br#"{"Number":null}"#).unwrap();
        assert_eq!(value, Choice::Number(None));
        assert_eq!(json::encode(&value).unwrap(), br#"{"Number":null}"#);
        assert_eq!(
            json::decode::<Choice>(br#"{"fl\u0061g":true}"#).unwrap(),
            Choice::Flag(true)
        );
        for input in [
            r#"{"Number":null,"flag":false}"#,
            r#"{"flag":false,"Number":null}"#,
            r#""flag""#,
            r#"{"Flag":true}"#,
        ] {
            assert!(json::decode::<Choice>(input.as_bytes()).is_err(), "{input}");
        }
    }

    /// Same fields as the bnb compatibility fixture.
    #[codec(json)]
    struct Heartbeat {
        /// Reporting device.
        device_id: u16,

        /// Uptime in seconds.
        uptime_s: u32,

        /// Number of errors.
        errors: u8,
    }

    /// String and size subset of the media inspection report.
    #[codec(json)]
    struct Report {
        /// Display path.
        path: String,

        /// File size.
        size: u64,
    }

    #[test]
    fn codec_only() {
        let bytes = br#"{"device_id":2561,"uptime_s":86400,"errors":2}"#;
        let beat = json::decode::<Heartbeat>(bytes).unwrap();
        assert_eq!(
            (beat.device_id, beat.uptime_s, beat.errors),
            (0x0a01, 86400, 2)
        );
        assert_eq!(json::encode(&beat).unwrap(), bytes);
        let report = json::decode::<Report>(br#"{"size":20,"path":"a\u001bb"}"#).unwrap();
        assert_eq!(
            json::encode(&report).unwrap(),
            br#"{"path":"a\u001bb","size":20}"#
        );
    }
}

#[cfg(feature = "derive")]
mod presence {
    use codec::{codec, json};

    type Maybe<T> = Option<T>;

    #[codec(json)]
    struct Record<T> {
        value: T,
    }

    #[codec(json)]
    struct Patch<T> {
        /// The outer option controls omission, even through aliases.
        #[json(three_state)]
        actor: Maybe<T>,
    }

    #[codec(json)]
    struct Defaults {
        /// Explicit null is a value distinct from missing.
        #[json(default = 3)]
        retries: Maybe<u8>,

        /// Always write a key even if absent on input.
        #[json(none = null)]
        name: Option<String>,

        /// Both overrides can be explicit.
        #[json(required, none = null)]
        source: Option<u32>,
    }

    #[test]
    fn type_selected_presence() {
        for input in ["{}", r#"{"value":null}"#] {
            let v: Record<Maybe<String>> = json::decode(input.as_bytes()).unwrap();
            assert_eq!(v.value, None);
            assert_eq!(json::encode(&v).unwrap(), b"{}");
        }
        assert!(json::decode::<Record<String>>(b"{}").is_err());
        let v: Record<Maybe<String>> = json::decode(br#"{"value":""}"#).unwrap();
        assert_eq!(v.value.as_deref(), Some(""));
        for (input, expected) in [
            ("{}", None),
            (r#"{"actor":null}"#, Some(None)),
            (r#"{"actor":7}"#, Some(Some(7))),
        ] {
            let v: Patch<Maybe<u32>> = json::decode(input.as_bytes()).unwrap();
            assert_eq!(v.actor, expected);
            let bytes = json::encode(&v).unwrap();
            assert_eq!(bytes, input.as_bytes());
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                serde_json::from_str::<serde_json::Value>(input).unwrap()
            );
        }
    }

    #[test]
    fn explicit_null_and_default() {
        assert!(json::decode::<Defaults>(b"{}").is_err());
        let mut v: Defaults = json::decode(br#"{"source":null}"#).unwrap();
        assert_eq!(v.retries, Some(3));
        assert_eq!(
            json::encode(&v).unwrap(),
            br#"{"retries":3,"name":null,"source":null}"#
        );
        v.retries = None;
        let bytes = json::encode(&v).unwrap();
        assert_eq!(bytes, br#"{"retries":null,"name":null,"source":null}"#);
        assert_eq!(json::decode::<Defaults>(&bytes).unwrap().retries, None);
    }

    #[test]
    fn standalone_and_array_options() {
        assert_eq!(
            json::decode::<Vec<Option<u8>>>(b"[null,1]").unwrap(),
            [None, Some(1)]
        );
        assert_eq!(json::encode(&vec![None, Some(1u8)]).unwrap(), b"[null,1]");
        assert!(json::decode::<Option<Option<u8>>>(b"null").is_err());
        assert!(json::encode(&Some(None::<u8>)).is_err());
        assert!(json::encode(&Some(())).is_err());
        assert!(json::encode(&Record { value: Some(()) }).is_err());
        assert!(json::encode(&vec![Some(())]).is_err());
        assert_eq!(json::encode(&Some(vec![None::<u8>])).unwrap(), b"[null]");
    }
}

#[cfg(feature = "derive")]
mod conversions {
    use codec::{codec, json};

    #[derive(Debug, PartialEq)]
    enum IdError {
        /// Reserved domain identifier.
        Reserved(u64),
    }

    impl core::fmt::Display for IdError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            write!(f, "{self:?}")
        }
    }
    impl core::error::Error for IdError {}

    #[codec(json, via = u64)]
    #[derive(Debug, Clone, Copy)]
    struct Id(u64);

    impl TryFrom<u64> for Id {
        type Error = IdError;
        fn try_from(value: u64) -> Result<Self, IdError> {
            if value == 42 {
                Err(IdError::Reserved(value))
            } else {
                Ok(Self(value))
            }
        }
    }
    impl From<Id> for u64 {
        fn from(id: Id) -> Self {
            id.0
        }
    }

    #[codec(json)]
    #[derive(Debug)]
    struct User {
        id: Id,
    }

    #[codec(json)]
    #[derive(Debug)]
    struct Users {
        users: Vec<User>,
    }

    #[derive(Debug)]
    struct Ignored;
    impl<'de> json::Decode<'de> for Ignored {
        fn decode(input: json::Decoder<'de, '_>) -> Result<Self, json::DecodeError> {
            let _ = Id::decode(input);
            Ok(Self)
        }
    }

    #[test]
    fn domain_failures_preserve_payload_and_location() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<json::DecodeError>();
        for (error, offset) in [
            (
                json::decode::<Users>(br#"{"users":[{"id":42}]}"#).unwrap_err(),
                16,
            ),
            (json::decode::<Ignored>(b" 42").unwrap_err(), 1),
        ] {
            assert_eq!(error.offset, offset);
            assert_eq!(error.cause::<IdError>(), Some(&IdError::Reserved(42)));
            assert!(error.cause::<std::io::Error>().is_none());
            assert_eq!(
                core::error::Error::source(&error).unwrap().to_string(),
                "Reserved(42)"
            );
        }
        for input in [r#""42""#, "18446744073709551616"] {
            let error = json::decode::<Id>(input.as_bytes()).unwrap_err();
            assert!(error.cause::<IdError>().is_none());
        }
        let value: Id = json::Limits {
            values: 1,
            ..Default::default()
        }
        .decode(b"0")
        .unwrap();
        assert_eq!(json::encode(&value).unwrap(), b"0");
    }
}

#[test]
fn arrays_are_exact_and_bounded() {
    assert_eq!(json::decode::<[u8; 0]>(b"[]").unwrap(), [0u8; 0]);
    assert_eq!(
        json::decode::<[u8; 1]>(b"[1,]").unwrap_err().kind,
        ErrorKind::Syntax
    );
    assert_eq!(json::decode::<[[u8; 2]; 1]>(b"[[1,2]]").unwrap(), [[1, 2]]);
    assert_eq!(json::encode(&[1u8, 2]).unwrap(), b"[1,2]");
    assert_eq!(
        json::decode::<[u8; 2]>(b"[1]").unwrap_err().kind,
        ErrorKind::ArrayLength(2)
    );
    assert_eq!(
        json::decode::<[u8; 0]>(b"[999]").unwrap_err().kind,
        ErrorKind::ArrayLength(0)
    );
    assert_eq!(
        json::decode::<[u8; 1]>(b"[1").unwrap_err().kind,
        ErrorKind::Eof
    );
    assert_eq!(
        json::decode::<[u8; 1]>(b"[1,999]").unwrap_err().kind,
        ErrorKind::ArrayLength(1)
    );
}

#[cfg(feature = "derive")]
mod binary {
    use codec::{codec, json};

    type Octets = Vec<u8>;

    #[codec(json)]
    #[derive(Debug, PartialEq)]
    struct Data {
        /// Opaque bytes.
        #[codec(bytes)]
        raw: Octets,

        /// Short input accepted.
        #[codec(bytes, pad = 0)]
        short: [u8; 2],

        /// Exactly one decoded byte.
        #[codec(bytes)]
        #[json(base64)]
        one: [u8; 1],
    }

    #[test]
    fn independent_vectors_and_invalid_inputs() {
        let input = br#"{"raw":"aB\u0043d","short":"fF","one":"/w=="}"#;
        let value: Data = json::decode(input).unwrap();
        assert_eq!(
            value,
            Data {
                raw: vec![0xab, 0xcd],
                short: [255, 0],
                one: [255]
            }
        );
        assert_eq!(
            json::encode(&value).unwrap(),
            br#"{"raw":"abcd","short":"ff00","one":"/w=="}"#
        );
        for (raw, short, one) in [
            ("f", "", "AA=="),
            ("gg", "", "AA=="),
            ("", "000000", "AA=="),
            ("", "", ""),
            ("", "", "AAA="),
            ("", "", "AA"),
            ("", "", "AB=="),
            ("", "", "A A="),
            ("", "", "_w=="),
        ] {
            let bytes = serde_json::to_vec(&serde_json::json!({"raw":raw,"short":short,"one":one}))
                .unwrap();
            assert!(json::decode::<Data>(&bytes).is_err(), "{raw} {short} {one}");
        }
    }
}
