//! Whole-message throughput: encode (`to_bytes`) and decode (`decode_exact`) of a
//! **realistic multi-field `#[bin]` message**, end to end — not a single field.
//!
//! The message is an IPv4-header shape (the canonical sub-byte-plus-scalars protocol
//! header): a `#[bitfield]` `version`/`ihl` byte, another for the flags + 13-bit
//! fragment offset, whole-byte and 16-/32-bit scalars, two addresses, and a
//! `#[br(count)]` variable-length options/payload tail. It exercises the mix a real
//! codec hits — unaligned bitfields, byte-aligned scalars, and a var-length `Vec` — so
//! the number is an **informational baseline** for whole-message throughput, not a
//! micro-benchmark of one operation. (No CI perf gate is attached; this is a local
//! baseline only.) `byte_runs_2x255` isolates two 255-byte `count_prefix` byte runs,
//! `counted_u16_1024`/`counted_u32_256` counted runs of wider integers beside a hand-written
//! loop, `fixed_44` a fixed-length message whose encoded size is known up front, and
//! `stream_envelope/16x40` sixteen back-to-back `MessageStream::read_message` calls.
//!
//! Run: cargo bench -p bitsandbytes --bench `message_bench`
//! (Reports under target/criterion/.)

use bnb::{BitBuf, BitEnum, bin, bitfield, u2, u3, u4, u6, u13};
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;
use std::time::Duration;

/// The first IPv4 header byte, with version in the high nibble and header length in the low
/// nibble.
#[bitfield(u8, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct VersionIhl {
    /// Four-bit IP version.
    version: u4,

    /// Header length in four-byte words.
    ihl: u4,
}

/// IPv4 fragmentation word, with three flag bits above the 13-bit fragment offset.
#[bitfield(u16, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct FlagsFrag {
    /// Three flag bits in the high end of the word.
    flags: u3,

    /// Thirteen-bit fragment offset in eight-byte units.
    frag_offset: u13,
}

/// IPv4 traffic class byte containing the six-bit DSCP and two-bit ECN fields.
#[bitfield(u8, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Tos {
    /// Six-bit service-class selector.
    dscp: DiffServ,

    /// Remaining two congestion-notification bits.
    ecn: u2,
}

/// Synthetic six-bit DSCP selector for the benchmark. Named classes start at zero and the
/// catch-all preserves all remaining codepoints.
#[derive(BitEnum, Clone, Copy, PartialEq, Debug)]
#[bit_enum(u6)]
enum DiffServ {
    /// Default benchmark class (0).
    Default,

    /// Second named benchmark class (1).
    Cs1,

    /// Third named benchmark class (2).
    Af11,

    /// Fourth named benchmark class (3).
    Ef,

    /// Raw selector outside the named cases.
    #[catch_all]
    Other(u6),
}

/// An IPv4-header-like whole message: sub-byte bitfields, scalar fields, two addresses,
/// and a length-prefixed variable-length options/payload tail.
#[bin(big)]
#[derive(Clone)]
struct Ipv4ish {
    /// Packed version and header-length fields.
    vi: VersionIhl,

    /// Service and congestion fields.
    tos: Tos,

    /// Length word stored in the synthetic header.
    total_len: u16,

    /// Identifier word used for fragmentation.
    ident: u16,

    /// Packed flags and fragment offset.
    flags_frag: FlagsFrag,

    /// Time-to-live byte.
    ttl: u8,

    /// Next-protocol selector.
    protocol: u8,

    /// Header checksum word.
    checksum: u16,

    /// Source address bytes.
    src: u32,

    /// Destination address bytes.
    dst: u32,

    /// Option or payload bytes preceded by a 16-bit byte count.
    #[brw(count_prefix = u16)]
    options: Vec<u8>,
}

fn sample() -> Ipv4ish {
    Ipv4ish {
        vi: VersionIhl::new()
            .with_version(u4::new(4))
            .with_ihl(u4::new(5)),
        tos: Tos::new().with_dscp(DiffServ::Ef).with_ecn(u2::new(0)),
        total_len: 20 + 40,
        ident: 0x1C46,
        flags_frag: FlagsFrag::new()
            .with_flags(u3::new(0b010))
            .with_frag_offset(u13::new(0)),
        ttl: 64,
        protocol: 17, // UDP
        checksum: 0xB1E6,
        src: 0xC0A8_0001, // 192.168.0.1
        dst: 0xC0A8_00C8, // 192.168.0.200
        options: (0..40u8).collect(),
    }
}

fn bench_message(c: &mut Criterion) {
    let msg = sample();
    let bytes = msg.to_bytes().unwrap();

    let mut g = c.benchmark_group("ipv4ish_message");
    g.bench_function("encode", |b| {
        b.iter(|| black_box(&msg).to_bytes().unwrap());
    });
    g.bench_function("decode", |b| {
        b.iter(|| Ipv4ish::decode_exact(black_box(&bytes)).unwrap());
    });
    g.finish();
}

/// Two length-prefixed byte runs, shaped like an RFC 1929 username/password request at its
/// 255-byte maximum: the byte-run encode/decode path, not per-field dispatch.
#[bin(big)]
struct Credentials {
    /// Authentication protocol version byte.
    version: u8,

    /// First length-prefixed byte sequence.
    #[brw(count_prefix = u8)]
    username: Vec<u8>,

    /// Second length-prefixed byte sequence.
    #[brw(count_prefix = u8)]
    password: Vec<u8>,
}

fn bench_byte_runs(c: &mut Criterion) {
    let msg = Credentials {
        version: 1,
        username: (0..=254u8).collect(),
        password: (0..=254u8).rev().collect(),
    };
    let bytes = msg.to_bytes().unwrap();
    let mut g = c.benchmark_group("byte_runs_2x255");
    g.throughput(Throughput::Bytes(bytes.len() as u64));
    g.bench_function("encode", |b| {
        b.iter(|| black_box(&msg).to_bytes().unwrap());
    });
    g.bench_function("decode", |b| {
        b.iter(|| Credentials::decode_exact(black_box(&bytes)).unwrap());
    });
    g.finish();
}

/// A transport envelope: the body length is independent of its interpretation.
#[bin(big)]
struct Envelope {
    /// Body following the 32-bit byte count.
    #[brw(count_prefix = u32)]
    body: Vec<u8>,
}

fn bench_incremental(c: &mut Criterion) {
    let mut group = c.benchmark_group("incremental_envelope");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(200));
    group.measurement_time(Duration::from_secs(1));
    for size in [64, 1024, 16 * 1024] {
        let wire = Envelope {
            body: vec![0x5a; size],
        }
        .to_bytes()
        .unwrap();
        group.throughput(Throughput::Bytes(wire.len() as u64));
        for chunk_size in [1, 64, 1500, wire.len()] {
            group.bench_with_input(
                BenchmarkId::new(size.to_string(), chunk_size),
                &chunk_size,
                |bench, &chunk_size| {
                    // Reuse the allocation between messages. Keep this harness usable
                    // against the 0.4 infallible and 0.5 fallible push APIs; an unbounded
                    // buffer has no capacity rejection in either version.
                    let mut buffer = BitBuf::with_capacity(wire.len());
                    bench.iter(|| {
                        for chunk in black_box(&wire).chunks(chunk_size) {
                            let _ = buffer.push(chunk);
                            if let Some(message) = buffer.pull::<Envelope>().unwrap() {
                                black_box(message);
                            }
                        }
                        assert!(buffer.is_empty());
                    });
                },
            );
        }
    }
    group.finish();
}

/// Variable-size element that forces the outer collection through general decoding, so the
/// benchmark measures replay without the byte-blob fast path.
#[bin(big)]
struct Element {
    /// Payload with its own one-byte length prefix.
    #[brw(count_prefix = u8)]
    body: Vec<u8>,
}

/// Counted sequence of elements that themselves have variable wire sizes.
#[bin(big)]
struct Collection {
    /// Elements following the 16-bit element count.
    #[brw(count_prefix = u16)]
    elements: Vec<Element>,
}

fn bench_element_replay(c: &mut Criterion) {
    let mut group = c.benchmark_group("incremental_element_replay");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(200));
    group.measurement_time(Duration::from_secs(1));
    for count in [64, 1024] {
        let wire = Collection {
            elements: (0..count).map(|_| Element { body: vec![0x5a] }).collect(),
        }
        .to_bytes()
        .unwrap();
        group.throughput(Throughput::Bytes(wire.len() as u64));
        for chunk_size in [1, wire.len()] {
            group.bench_with_input(
                BenchmarkId::new(count.to_string(), chunk_size),
                &chunk_size,
                |bench, &chunk_size| {
                    let mut buffer = BitBuf::with_capacity(wire.len());
                    bench.iter(|| {
                        for chunk in black_box(&wire).chunks(chunk_size) {
                            let _ = buffer.push(chunk); // unbounded; also runs against 0.4
                            if let Some(message) = buffer.pull::<Collection>().unwrap() {
                                black_box(message);
                            }
                        }
                        assert!(buffer.is_empty());
                    });
                },
            );
        }
    }
    group.finish();
}

// Identical harness on the immutable 0.5 baseline and hinted-reader candidate.
// Reuse the transport buffer; only the decoded body allocates per iteration.
#[cfg(feature = "net")]
fn bench_stream_reads(c: &mut Criterion) {
    use std::io::{self, Read};

    /// Reader that splits a fixed input into bounded chunks.
    struct Fragments<'a> {
        /// Unread input suffix.
        bytes: &'a [u8],

        /// Maximum bytes returned by one read.
        chunk: usize,
    }
    impl Read for Fragments<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let count = out.len().min(self.chunk);
            self.bytes.read(&mut out[..count])
        }
    }

    let envelope = |body: usize| {
        Envelope {
            body: vec![0x5a; body],
        }
        .to_bytes()
        .unwrap()
    };
    // Each case: its name, the wire, and how many messages that wire holds. The last is
    // sixteen 44-byte messages read back one call at a time, so with a chunk as long as
    // the wire fifteen of the sixteen calls find their message already buffered. It shares
    // the loop below so `read_message` keeps a single call site: a second one changes how
    // it is compiled here and moves every timing in this group.
    let mut cases: Vec<(String, Vec<u8>, usize)> = [64, 1024, 16 * 1024]
        .into_iter()
        .map(|size| (size.to_string(), envelope(size), 1))
        .collect();
    cases.push(("16x40".to_owned(), envelope(40).repeat(16), 16));

    let mut group = c.benchmark_group("stream_envelope");
    group.sample_size(20);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(2));
    for (name, wire, messages) in &cases {
        group.throughput(Throughput::Bytes(wire.len() as u64));
        for chunk in [1, 64, wire.len()] {
            group.bench_with_input(BenchmarkId::new(name, chunk), &chunk, |bench, &chunk| {
                let mut stream =
                    bnb::MessageStream::bounded(Fragments { bytes: &[], chunk }, wire.len());
                bench.iter(|| {
                    stream.get_mut().bytes = black_box(wire);
                    for _ in 0..*messages {
                        black_box(stream.read_message::<Envelope>().unwrap());
                    }
                });
            });
        }
    }
    group.finish();
}

#[cfg(not(feature = "net"))]
fn bench_stream_reads(_: &mut Criterion) {}

/// A fixed-length 44-byte message: every field has a constant width, so `to_bytes` knows
/// the encoded size before it writes.
#[bin(big)]
#[derive(Clone)]
struct Fixed44 {
    /// 16-bit message type at the start of the frame.
    kind: u16,

    /// Flag word immediately after the type.
    flags: u16,

    /// Sequence word in the fixed header.
    seq: u32,

    /// Acknowledgment word in the fixed header.
    ack: u32,

    /// 64-bit source identifier.
    src: u64,

    /// 64-bit destination identifier.
    dst: u64,

    /// Sixteen trailing digest bytes.
    digest: [u8; 16],
}

fn fixed44() -> Fixed44 {
    Fixed44 {
        kind: 0x0102,
        flags: 0x8001,
        seq: 0x1C46_B1E6,
        ack: 0x0BAD_F00D,
        src: 0x0011_2233_4455_6677,
        dst: 0x8899_AABB_CCDD_EEFF,
        digest: [0x5A; 16],
    }
}

fn bench_fixed(c: &mut Criterion) {
    let msg = fixed44();
    let bytes = msg.to_bytes().unwrap();
    assert_eq!(bytes.len(), 44);
    let mut g = c.benchmark_group("fixed_44");
    g.bench_function("encode", |b| {
        b.iter(|| black_box(&msg).to_bytes().unwrap());
    });
    g.bench_function("decode", |b| {
        b.iter(|| Fixed44::decode_exact(black_box(&bytes)).unwrap());
    });
    g.finish();
}

/// A counted run of 16-bit integers: the element type is not a byte, so the run is not
/// the `u8` byte-run path.
#[bin(big)]
struct Words {
    /// Counted 16-bit values, exercising a multi-byte element loop.
    #[brw(count_prefix = u16)]
    words: Vec<u16>,
}

/// As [`Words`], with 32-bit elements.
#[bin(big)]
struct Dwords {
    /// Counted 32-bit values, exercising a wider element loop.
    #[brw(count_prefix = u16)]
    words: Vec<u32>,
}

/// Counted runs of `u16` and `u32`, each beside the loop one would write by hand for the
/// same wire format (a big-endian `u16` count, then big-endian elements).
#[allow(clippy::cast_possible_truncation)] // The counts are the literals below.
fn bench_counted_runs(c: &mut Criterion) {
    let words = Words {
        words: (0..1024u16).map(|i| i.wrapping_mul(0x9E37)).collect(),
    };
    let wire = words.to_bytes().unwrap();
    let mut g = c.benchmark_group("counted_u16_1024");
    g.throughput(Throughput::Bytes(wire.len() as u64));
    g.bench_function("encode", |b| {
        b.iter(|| black_box(&words).to_bytes().unwrap());
    });
    g.bench_function("encode_hand", |b| {
        b.iter(|| {
            let items = &black_box(&words).words;
            let mut out = Vec::with_capacity(2 + items.len() * 2);
            out.extend_from_slice(&(items.len() as u16).to_be_bytes());
            for item in items {
                out.extend_from_slice(&item.to_be_bytes());
            }
            out
        });
    });
    g.bench_function("decode", |b| {
        b.iter(|| Words::decode_exact(black_box(&wire)).unwrap());
    });
    g.bench_function("decode_hand", |b| {
        b.iter(|| {
            let (count, body) = black_box(&wire[..]).split_at(2);
            let count = usize::from(u16::from_be_bytes([count[0], count[1]]));
            let items: Vec<u16> = body[..count * 2]
                .chunks_exact(2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                .collect();
            items
        });
    });
    g.finish();

    let dwords = Dwords {
        words: (0..256u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
    };
    let wire = dwords.to_bytes().unwrap();
    let mut g = c.benchmark_group("counted_u32_256");
    g.throughput(Throughput::Bytes(wire.len() as u64));
    g.bench_function("encode", |b| {
        b.iter(|| black_box(&dwords).to_bytes().unwrap());
    });
    g.bench_function("encode_hand", |b| {
        b.iter(|| {
            let items = &black_box(&dwords).words;
            let mut out = Vec::with_capacity(2 + items.len() * 4);
            out.extend_from_slice(&(items.len() as u16).to_be_bytes());
            for item in items {
                out.extend_from_slice(&item.to_be_bytes());
            }
            out
        });
    });
    g.bench_function("decode", |b| {
        b.iter(|| Dwords::decode_exact(black_box(&wire)).unwrap());
    });
    g.bench_function("decode_hand", |b| {
        b.iter(|| {
            let (count, body) = black_box(&wire[..]).split_at(2);
            let count = usize::from(u16::from_be_bytes([count[0], count[1]]));
            let items: Vec<u32> = body[..count * 4]
                .chunks_exact(4)
                .map(|quad| u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
                .collect();
            items
        });
    });
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default();
    targets = bench_message, bench_byte_runs, bench_fixed, bench_counted_runs, bench_incremental, bench_element_replay, bench_stream_reads
}
criterion_main!(benches);
