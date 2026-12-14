//! Coverage-guided promotion of the `decode_arbitrary_bytes_never_panics` proptest in
//! `bnb/tests/fuzz_roundtrip.rs`. The dual-use safety contract: a parser fed
//! hostile/garbage bytes returns `Ok` or `Err` — **never panics, never reads out of
//! bounds, never loops unboundedly**. libFuzzer drives the byte string; ASan/UBSan
//! (linked by `cargo fuzz`) catch memory/UB the `#[should_panic]`-free proptest can't.
//!
//! Run: `cargo +nightly fuzz run decode`.
#![no_main]

use bnb::{
    BitEnum, BitError, BitOrder, BufSource, ByteOrder, Layout, NormalizeEnumAliases, Source,
    StreamBitReader, bin, prelude::*, u1, u4, u6, u12,
};
use libfuzzer_sys::fuzz_target;

// --- shapes (mirror tests/fuzz_roundtrip.rs) ----------------------------------

/// Byte-aligned header — a total parser, 8 bytes.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Header {
    /// First 16-bit word of the round-trip fixture.
    a: u16,

    /// Adjacent 16-bit word used to check ordering across fields.
    b: u16,

    /// Final 32-bit word used to check multibyte ordering.
    c: u32,
}

/// Sub-byte frame — total, 16 bits = 2 bytes.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Frame {
    /// Four-bit discriminator at the start of the frame.
    tag: u4,

    /// Twelve-bit value that spans the byte boundary.
    len: u12,
}

/// A catch-all enum makes decode total over its width.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u8)]
#[repr(u8)]
enum Kind {
    /// First named discriminator, encoded as 1.
    A = 1,

    /// Second named discriminator, encoded as 2.
    B = 2,

    /// Preserves the remaining discriminator values.
    #[catch_all]
    Other(u8),
}

/// Enum + scalar — total, 3 bytes.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Tagged {
    /// Open discriminator decoded before the scalar.
    kind: Kind,

    /// 16-bit payload following the discriminator.
    value: u16,
}

/// A count-driven `Vec` whose length is derived (never stored) — the attacker-
/// controlled-`count` push guard lives here.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Counted {
    /// Wire element count recomputed from the payload on encode.
    #[br(temp)]
    #[bw(calc = self.items.len() as u8)]
    n: u8,

    /// Sequence of 16-bit elements governed by the prefix.
    #[br(count = n)]
    items: Vec<u16>,
}

/// A conditional `Option`.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Optional {
    /// A nonzero marker enables the optional payload.
    present: u8,

    /// 16-bit extension decoded when the marker is set.
    #[br(if(present != 0))]
    ext: Option<u16>,
}

/// A magic-prefixed message — decode of arbitrary bytes usually fails `BadMagic`.
#[bin(big, magic = 0xABCDu16)]
#[derive(Debug, Clone, PartialEq)]
struct Magic {
    /// Word read after the required magic prefix.
    body: u16,
}

/// A pointer-following message: it ends wherever `off` sends the cursor, possibly before
/// its own start — the shape that must not stall a slice walk.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Jump {
    /// Absolute byte offset of the target.
    off: u8,

    /// Byte at the requested position.
    #[br(seek = off.bytes())]
    target: u8,
}

/// Contains itself through a counted `Vec`: each nonzero byte opens one more level.
#[bin]
#[derive(Debug)]
struct Node {
    /// Number of child nodes immediately following this node.
    n: u8,

    /// Recursively decoded child nodes.
    #[br(count = n)]
    kids: Vec<Node>,
}

/// The header again, least significant byte first.
#[bin(little)]
#[derive(Debug, Clone, PartialEq)]
struct HeaderLe {
    /// First 16-bit word of the round-trip fixture.
    a: u16,

    /// Adjacent 16-bit word used to check ordering across fields.
    b: u16,

    /// Final 32-bit word used to check multibyte ordering.
    c: u32,
}

/// The sub-byte frame again, filled from the low bit of each byte.
#[bin(bits = lsb, bytes = little)]
#[derive(Debug, Clone, PartialEq)]
struct FrameLsb {
    /// Four-bit discriminator at the start of the frame.
    tag: u4,

    /// Twelve-bit value that spans the byte boundary.
    len: u12,
}

/// Every field at most a byte or whole bytes on a byte boundary: the shape a fixed-length
/// message decodes from one window of its whole length.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Windowed {
    /// Upper half of the first byte.
    high: u4,

    /// Lower half of the first byte.
    low: u4,

    /// Aligned 16-bit value in the same read window.
    word: u16,

    /// Three trailing whole bytes.
    tail: [u8; 3],
}

/// A LEB128 length through the crate's own field codec, then a byte.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Varint {
    /// Unsigned value encoded with the LEB128 field codec.
    #[br(parse_with = bnb::codecs::leb128::parse)]
    #[bw(write_with = bnb::codecs::leb128::write)]
    n: u64,

    /// Byte following the variable-length integer.
    tail: u8,
}

/// The channel a [`Wild`] body arrived on.
#[derive(BitEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[bit_enum(u1)]
enum Channel {
    /// Selects traffic-specific body dispatch.
    Traffic,

    /// Selects control-specific body dispatch.
    Control,
}

/// Named tags where some variants leave `channel` out and match any value of it; the most
/// specific matching variant must win, and `Any` is shadowed on both channels.
#[bin(ctx(channel: Channel, code: u6))]
#[derive(Debug, Clone, PartialEq)]
enum WildBody {
    /// Code 1 wildcard shadowed by both channel-specific cases.
    #[bin(tag(code = 0x01))]
    Any(u8),

    /// Code 1 payload on the traffic channel.
    #[bin(tag(channel = Channel::Traffic, code = 0x01))]
    Traffic(u8),

    /// Code 1 payload on the control channel.
    #[bin(tag(channel = Channel::Control, code = 0x01))]
    Control(u8),

    /// Code 4 payload shared by both channels.
    #[bin(tag(code = 0x04))]
    Shared(u8),

    /// Fallback retaining the unrecognized selector and payload.
    #[catch_all]
    Unknown {
        /// Original channel supplied by the outer frame.
        channel: Channel,

        /// Unmatched six-bit selector.
        code: u6,

        /// Payload byte preserved for round-trip encoding.
        raw: u8,
    },
}

/// A total two-byte parser around [`WildBody`]: the channel is stored, the code derived.
#[bin(big)]
#[derive(Debug, Clone, PartialEq)]
struct Wild {
    /// Leading bit independent of body selection.
    flag: u1,

    /// Channel supplied to the body decoder.
    channel: Channel,

    /// Wire selector regenerated from the selected body when encoding.
    #[br(temp)]
    #[bw(calc = self.body.code())]
    code: u6,

    /// Payload dispatched using both channel and code.
    #[br(ctx { channel, code })]
    body: WildBody,
}

/// A one-byte region length, then a counted message that must fill the region exactly.
fn in_region<S: Source>(r: &mut S) -> Result<Counted, BitError> {
    let len = usize::from(r.read::<u8>()?);
    let mut region = r.limit_bytes(len)?;
    let value = <Counted as bnb::BitDecode>::bit_decode(&mut region)?;
    region.finish()?;
    Ok(value)
}

/// A bounded byte payload exercising partial incremental bulk reads.
fn bytes_in_region<S: Source>(r: &mut S) -> Result<Vec<u8>, BitError> {
    let len = usize::from(r.read::<u8>()?);
    r.limit_bytes(len)?.read_bytes(len)
}

/// An incremental window with a custom bulk byte parser.
#[bin(big, read_only)]
#[derive(Debug, PartialEq)]
struct BulkRegion {
    /// Bytes returned only once the complete declared body arrives.
    #[br(parse_with = bytes_in_region)]
    bytes: Vec<u8>,
}

/// A message behind a window that its reads cannot cross.
#[bin(big, read_only)]
#[derive(Debug, PartialEq)]
struct Region {
    /// Counted payload required to consume its declared byte region.
    #[br(parse_with = in_region)]
    inner: Counted,
}

const BIG: Layout = Layout {
    bit: BitOrder::Msb,
    byte: ByteOrder::Big,
};
const LITTLE: Layout = Layout {
    bit: BitOrder::Msb,
    byte: ByteOrder::Little,
};
const LSB_LITTLE: Layout = Layout {
    bit: BitOrder::Lsb,
    byte: ByteOrder::Little,
};

/// One message off the front of `data`, three ways: from the slice, from a forward reader
/// that holds nothing, and from one that retains what it read. The same message or no
/// message from all three; and the bytes the slice decode says it used decode alone to
/// that message.
macro_rules! one_message_whichever_reader {
    ($data:expr, $($ty:ty => $layout:expr),* $(,)?) => {$(
        let slice = <$ty>::decode_prefix($data);
        let forward = <$ty>::decode(&mut StreamBitReader::with_layout($data, $layout));
        let retained = <$ty>::decode(&mut BufSource::with_capacity_and_layout(
            $data,
            usize::MAX,
            $layout,
        ));
        let value = slice.as_ref().ok().map(|(value, _)| value);
        assert_eq!(value, forward.as_ref().ok(), concat!(stringify!($ty), ": forward reader"));
        assert_eq!(value, retained.as_ref().ok(), concat!(stringify!($ty), ": retaining reader"));
        if let Ok((value, used)) = &slice {
            assert_eq!(
                <$ty>::decode_exact(&$data[..*used]).as_ref().ok(),
                Some(value),
                concat!(stringify!($ty), ": its own prefix")
            );
        }
    )*};
}

/// An exact byte region containing two-byte elements.
#[bin(big)]
#[derive(Debug, PartialEq)]
struct ByteRegion {
    /// A partial final word must fail at the region boundary.
    #[brw(size_prefix = u8)]
    words: Vec<u16>,
}

/// A byte codec whose wire value depends on external context.
#[bin(big, ctx(r#key: u8))]
#[derive(Debug, PartialEq)]
struct KeyedByte {
    /// XOR is an independent, reversible reference mapping.
    #[br(map = |raw: u8| raw ^ key)]
    #[bw(map = |value: &u8| {
        use core::primitive::u8 as key;
        let _: key = 0;
        #[cfg(any())]
        let key = 7u8;
        *value ^ key
    })]
    value: u8,
}

/// A later key must not replace external context for the preceding child.
#[bin(big, ctx(key: u8))]
struct LaterContextKey {
    /// Uses the externally supplied key.
    #[br(ctx { key })]
    child: KeyedByte,

    /// Becomes visible only after the child.
    key: u8,
}

/// An earlier key supplies the following little-endian mapped word.
#[bin(little, ctx(key: u8))]
struct EarlierContextKey {
    /// Shadows external context on both codec paths.
    key: u8,

    /// Written using the same earlier field as the decoder.
    #[br(map = |raw: u16| raw ^ u16::from(key))]
    #[bw(map = |value: &u16| *value ^ u16::from(key))]
    value: u16,
}

/// Both enum-arm binding and per-element context follow declaration order.
#[bin(big, ctx(r#key: u8))]
enum ContextRows {
    /// The stored key follows the keyed elements.
    #[bin(magic = 1u8)]
    Later {
        /// Every element uses external context.
        #[brw(count_prefix = u8)]
        #[br(ctx { key })]
        items: Vec<KeyedByte>,

        /// This key cannot affect the preceding items.
        key: u8,
    },

    /// The stored key precedes the keyed elements.
    #[bin(magic = 2u8)]
    Earlier {
        /// This key shadows the external value.
        key: u8,

        /// Every element receives the earlier stored key.
        #[brw(count_prefix = u8)]
        #[br(ctx { key })]
        items: Vec<KeyedByte>,
    },
}

/// Canonical context is propagated through a temporary to mapping and calculation.
#[bin(big, ctx(key: u8))]
struct CanonicalContext {
    /// Normalization supplies zero to the rest of the wire fields.
    #[reserved]
    key: u8,

    /// Both canonical writers must bind the normalized predecessor.
    #[br(temp)]
    #[bw(calc = key)]
    r#tag: u8,

    /// Mapping uses the same effective tag as the decoder.
    #[br(map = |raw: u8| raw ^ tag)]
    #[bw(map = |value: &u8| *value ^ tag)]
    value: u8,

    /// Stored checks normalize using the same temporary binding.
    #[bw(calc = tag)]
    check: u8,
}

/// A replayed wire temporary shares a spelling with an old canonical memo.
#[bin(big, no_builder)]
struct Replay {
    /// Value used to vary both computations independently of the stale fields.
    value: u8,

    /// A stored calculation must survive the subsequent temporary.
    #[bw(calc = self.value)]
    check: u8,

    /// This temporary used to replace the memo for check.
    #[br(temp)]
    #[bw(calc = !self.value)]
    __bnb_canon_check: u8,

    /// Forces the memory helpers to replay the temporary.
    #[bw(calc = __bnb_canon_check)]
    inverse: u8,
}

/// A trailer measures keyed elements before a later key shadows their context.
#[bin(big, ctx(key: u8))]
#[derive(Debug)]
struct TrailedContextRows {
    /// The source includes its own count prefix.
    #[brw(count_prefix = u8)]
    #[br(ctx { key })]
    items: Vec<KeyedByte>,

    /// Written after the source, without affecting its retained measurement.
    key: u8,

    /// Exact emitted source bytes.
    #[bw(auto_len = bytes(r#items))]
    len: bnb::WireLen<u16>,
}

/// Named selector conditions, accessors and capture fields share logical names.
#[bin(big, ctx(r#kind: u8))]
enum RawChoice {
    /// Plain spelling selects the first case.
    #[bin(tag(kind = 1u8))]
    First(u8),

    /// Raw spelling selects a distinct case.
    #[bin(tag(r#kind = 2u8))]
    Second(u8),

    /// Plain capture field corresponds to the raw selector declaration.
    #[catch_all]
    Other {
        /// Captured without consuming bytes.
        kind: u8,

        /// Only wire byte.
        value: u8,
    },
}

/// A glob imports a key different from the preceding context-shadowing field.
mod glob_key {
    /// Lowercase is deliberate so the imported binding shadows key.
    #[allow(non_upper_case_globals)]
    pub(super) const key: u8 = 7;
}

/// Native import resolution must survive encode expression rewriting.
#[bin(big, ctx(key: u8))]
struct GlobMapped {
    /// The glob overrides this stored key only inside its callback.
    key: u8,

    /// Independent XOR with the imported constant.
    #[br(map = |raw: u8| { #[allow(clippy::wildcard_imports)] use glob_key::*; raw ^ key })]
    #[bw(map = |value: &u8| { #[allow(clippy::wildcard_imports)] use glob_key::*; *value ^ key })]
    value: u8,
}

/// A counted encoder must reject an element that emits no bits.
#[bin(big)]
struct ZeroWidth {}

/// The encode progress rule must agree with the counted decoder.
#[bin(big)]
struct ZeroWidthRun {
    /// Nonempty lists are physically ambiguous without element progress.
    #[brw(count_prefix = u8)]
    items: Vec<ZeroWidth>,
}

fuzz_target!(|data: &[u8]| {
    if let Some((&key, body)) = data.split_first() {
        let value = body.first().copied().unwrap_or(0);
        let check = body.get(1).copied().unwrap_or(0);
        let choice = RawChoice::decode_with_exact(&[value], RawChoiceCtx::new(key)).unwrap();
        match (&choice, key) {
            (RawChoice::First(actual), 1) | (RawChoice::Second(actual), 2) => {
                assert_eq!(*actual, value)
            }
            (
                RawChoice::Other {
                    kind,
                    value: actual,
                },
                key,
            ) if key != 1 && key != 2 => {
                assert_eq!((*kind, *actual), (key, value));
            }
            _ => panic!("named selector chose a different logical condition"),
        }
        assert_eq!(choice.kind(), key);
        assert_eq!(choice.to_bytes().unwrap(), [value]);
        let replay = Replay {
            value,
            check,
            inverse: key,
        };
        let expected = [value, value, !value, !value];
        assert_eq!(replay.to_canonical_bytes().unwrap(), expected);
        assert_eq!(replay.to_canonical().to_bytes().unwrap(), expected);

        let canonical = CanonicalContext { key, value, check };
        assert_eq!(
            canonical.to_bytes().unwrap(),
            [key, key, value ^ key, check]
        );
        assert_eq!(canonical.to_canonical_bytes().unwrap(), [0, 0, value, 0]);
        let canonical = canonical.to_canonical();
        assert!(canonical.is_canonical());
        assert_eq!(canonical.to_bytes().unwrap(), [0, 0, value, 0]);

        let glob = GlobMapped::decode_with_exact(&[key, value], GlobMappedCtx::new(0)).unwrap();
        assert_eq!(glob.value, value ^ 7);
        assert_eq!(glob.to_bytes().unwrap(), [key, value]);

        let row_body = &body[..body.len().min(64)];
        let row = TrailedContextRows {
            items: row_body.iter().map(|&value| KeyedByte { value }).collect(),
            key: key.wrapping_add(1),
            len: bnb::WireLen::auto(),
        };
        let wire = row.to_bytes_with(TrailedContextRowsCtx::new(key)).unwrap();
        let mut expected = vec![u8::try_from(row_body.len()).unwrap()];
        expected.extend(row_body.iter().map(|value| value ^ key));
        expected.push(key.wrapping_add(1));
        expected.extend(u16::try_from(row_body.len() + 1).unwrap().to_be_bytes());
        assert_eq!(wire, expected);

        let split = usize::from(key) % wire.len();
        let mut buffer = bnb::BitBuf::new();
        buffer.push(&wire[..split]).unwrap();
        assert!(
            buffer
                .try_pull_with::<TrailedContextRows, _>(BIG, TrailedContextRowsCtx::new(key))
                .unwrap_err()
                .is_incomplete()
        );
        assert_eq!(buffer.bit_len(), split * 8);
        buffer.push(&wire[split..]).unwrap();
        buffer.push(&[0xbe, 0xef]).unwrap();
        let decoded = buffer
            .try_pull_with::<TrailedContextRows, _>(BIG, TrailedContextRowsCtx::new(key))
            .unwrap();
        assert_eq!(
            decoded
                .to_bytes_with(TrailedContextRowsCtx::new(key))
                .unwrap(),
            wire
        );
        assert_eq!(buffer.bit_len(), 16);
        assert_eq!(buffer.try_pull::<u16>().unwrap(), 0xbeef);

        if let Ok(value) = LaterContextKey::decode_with_exact(body, LaterContextKeyCtx::new(key)) {
            assert_eq!(value.child.value, body[0] ^ key);
            assert_eq!(
                value.to_bytes_with(LaterContextKeyCtx::new(key)).unwrap(),
                body
            );
        }
        if let Ok(value) =
            EarlierContextKey::decode_with_exact(body, EarlierContextKeyCtx::new(key))
        {
            let expected = u16::from_le_bytes([body[1], body[2]]) ^ u16::from(body[0]);
            assert_eq!(value.value, expected);
            assert_eq!(value.to_bytes().unwrap(), body);
        }
        if let Ok(value) = ContextRows::decode_with_exact(body, ContextRowsCtx::new(key)) {
            let (items, mask, start) = match &value {
                ContextRows::Later { items, .. } => (items, key, 2),
                ContextRows::Earlier { items, key } => (items, *key, 3),
            };
            for (item, raw) in items.iter().zip(&body[start..start + items.len()]) {
                assert_eq!(item.value, raw ^ mask);
            }
            assert_eq!(value.to_bytes_with(ContextRowsCtx::new(key)).unwrap(), body);
        }
        let items = (0..key).map(|_| ZeroWidth {}).collect();
        let encoded = ZeroWidthRun { items }.to_bytes();
        if key == 0 {
            assert_eq!(encoded.unwrap(), [0]);
        } else {
            assert_eq!(encoded.unwrap_err().kind, bnb::ErrorKind::NoProgress);
        }
    }

    // A failed incremental word run retains the complete input. A success
    // consumes exactly the count and its words, leaving any following frame.
    let mut buffer = bnb::BitBuf::new();
    buffer.push(data).unwrap();
    match buffer.try_pull::<Counted>() {
        Ok(value) => {
            let used = 1 + 2 * usize::from(data[0]);
            assert_eq!(value.to_bytes().unwrap(), &data[..used]);
            assert_eq!(buffer.bit_len(), (data.len() - used) * 8);
        }
        Err(error) => {
            assert!(error.is_incomplete());
            assert!(data.is_empty() || data.len() < 1 + 2 * usize::from(data[0]));
            assert_eq!(buffer.bit_len(), data.len() * 8);
        }
    }

    // A bounded stream reads exactly its declared body on success.
    if let Some((&n, body)) = data.split_first() {
        let mut stream = StreamBitReader::new(body);
        let bytes = bnb::codecs::prefixed::read_list_body::<_, u8>(&mut stream, usize::from(n));
        assert_eq!(bytes.as_deref().ok(), body.get(..usize::from(n)));
        assert_eq!(stream.bit_pos(), body.len().min(usize::from(n)) * 8);
    }

    let mut bulk = bnb::BitBuf::new();
    for chunk in data.chunks(1) {
        bulk.push(chunk).unwrap();
        match bulk.try_pull_with::<BulkRegion, _>(BIG, ()) {
            Ok(value) => {
                assert_eq!(value.bytes.len(), usize::from(data[0]));
                assert_eq!(value.bytes, data[1..=usize::from(data[0])]);
                break;
            }
            Err(error) => {
                assert!(error.is_incomplete());
                assert!(bulk.bit_len() < (1 + usize::from(data[0])) * 8);
            }
        }
    }

    let region = ByteRegion::decode_exact(data);
    let complete = data
        .split_first()
        .is_some_and(|(&n, body)| body.len() == usize::from(n) && n % 2 == 0);
    assert_eq!(region.is_ok(), complete);
    if let Ok(region) = region {
        assert_eq!(region.to_bytes().unwrap(), data);
    }

    if let Some(&raw) = data.first() {
        let mut built = Tagged::builder()
            .kind(Kind::Other(raw))
            .value(7)
            .build()
            .unwrap();
        assert_eq!(built.kind, Kind::from(raw));
        assert_eq!(built.to_bytes().unwrap(), [raw, 0, 7]);
        let normalized = built.clone();
        built.normalize_enum_aliases();
        assert_eq!(built, normalized);
    }
    // Property 2 — decode of arbitrary bytes never panics. Every entry point on
    // every shape must be equally robust.
    let _ = Header::decode_exact(data);
    let _ = Frame::decode_exact(data);
    let _ = Tagged::decode_exact(data);
    let _ = Counted::decode_exact(data);
    let _ = Optional::decode_exact(data);
    let _ = Magic::decode_exact(data);
    let _ = Header::peek(data);
    let _ = Counted::peek(data);
    let _ = Counted::decode_all(data);
    let _ = Counted::decode_iter(data).count();
    // A walk decodes at most one message per input bit, plus the one that stops it —
    // even when a message seeks backward.
    let bound = data.len() * 8 + 1;
    let _ = Jump::decode_all(data);
    assert!(
        Jump::decode_iter(data).take(bound + 1).count() <= bound,
        "a slice walk must terminate"
    );

    // A recursive type ends in an error, never a stack overflow: past the depth budget
    // (129 leading nonzero bytes open 129 nested `Vec`s) it is exactly `TooDeep`.
    let deep = usize::try_from(bnb::MAX_DECODE_DEPTH).unwrap();
    let node = Node::decode_exact(data);
    if data.len() > deep && data[..=deep].iter().all(|&b| b != 0) {
        assert_eq!(node.unwrap_err().kind, bnb::ErrorKind::TooDeep);
    }

    // Property 4 — a message is the same message whichever reader it comes through, in
    // every layout, behind a window, and through a field codec.
    one_message_whichever_reader!(
        data,
        Header => BIG,
        HeaderLe => LITTLE,
        Frame => BIG,
        FrameLsb => LSB_LITTLE,
        Windowed => BIG,
        Tagged => BIG,
        Counted => BIG,
        Optional => BIG,
        Magic => BIG,
        Varint => BIG,
        Region => BIG,
        ByteRegion => BIG,
    );
    for (bijection, bytes) in [
        (
            HeaderLe::decode_exact(data).map(|v| v.to_bytes().unwrap()),
            "HeaderLe",
        ),
        (
            FrameLsb::decode_exact(data).map(|v| v.to_bytes().unwrap()),
            "FrameLsb",
        ),
        (
            Windowed::decode_exact(data).map(|v| v.to_bytes().unwrap()),
            "Windowed",
        ),
    ] {
        if let Ok(again) = bijection {
            assert_eq!(again, data, "{bytes} is not a bijection");
        }
    }

    // Property 3 — decode ∘ encode = id for the fixed-length total parsers. Any
    // byte string of the right length decodes (the parser is total) and re-encodes
    // to exactly those bytes (a bijection); an asymmetry is a real bug.
    if let Ok(h) = Header::decode_exact(data) {
        assert_eq!(h.to_bytes().unwrap(), data, "Header is not a bijection");
    }
    if let Ok(f) = Frame::decode_exact(data) {
        assert_eq!(f.to_bytes().unwrap(), data, "Frame is not a bijection");
    }
    if let Ok(t) = Tagged::decode_exact(data) {
        assert_eq!(t.to_bytes().unwrap(), data, "Tagged is not a bijection");
    }
    if let Ok(w) = Wild::decode_exact(data) {
        assert!(
            !matches!(w.body, WildBody::Any(_)),
            "a wildcard shadowed a specific tag"
        );
        assert_eq!(w.to_bytes().unwrap(), data, "Wild is not a bijection");
    }
});
