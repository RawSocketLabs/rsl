//! Performance measurements for `bnb`, benchmarked **against the crates it
//! replaces** (`bitbybit`, `modular-bitfield-msb`) and a hand-written
//! shift/mask baseline, on an identical 16-bit MSB-first field
//! (`a:5 | b:7 | c:4`, the DNS-header shape).
//!
//! The point is to substantiate the design claim: an integer-backed `#[bitfield]`
//! is as fast as hand-written bit twiddling, and at least on par with the
//! existing crates — so migrating to `bnb` costs nothing at runtime.
//!
//! Run:        cargo bench -p bnb
//! Flamegraph: cargo bench -p bnb -- --profile-time 5
//! (Reports under target/criterion/.)

use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;

// --- `bnb` ----------------------------------------------------------------
use bnb::{BitEnum, bitfield, u4, u5, u7};

/// Packed reference layout used for comparing bitfield access and construction.
#[bitfield(u16, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct BitsState {
    /// Upper five bits of the packed state.
    a: u5,

    /// Middle seven bits.
    b: u7,

    /// Low four bits.
    c: u4,
}

// --- `bitbybit` (the dns crate's choice) ----------------------------------
#[allow(unreachable_pub)] // bitbybit generates public helper items inside this private comparison module.
mod bb {
    pub(crate) use arbitrary_int::{u4, u5, u7};
    use bitbybit::bitfield;

    /// Equivalent comparison-crate layout for the five-, seven- and four-bit benchmark fields.
    #[bitfield(u16, default = 0)] // bitbybit already generates Clone/Copy
    pub(crate) struct State {
        /// Upper five bits of the packed state.
        #[bits(11..=15, rw)]
        pub a: u5,

        /// Middle seven bits.
        #[bits(4..=10, rw)]
        pub b: u7,

        /// Low four bits.
        #[bits(0..=3, rw)]
        pub c: u4,
    }
}

// --- `modular-bitfield-msb` (the nbt crate's choice) ----------------------
// `modular_bitfield`'s `#[bitfield]` always emits a `pub` struct regardless of the
// declared visibility, so this comparison-only module can't narrow it; allow the
// `unreachable_pub` it produces here rather than across the whole bench.
#[allow(unreachable_pub)]
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "modular-bitfield-msb generates the getters with an immutable receiver"
)]
mod mb {
    use modular_bitfield_msb::prelude::*;

    /// Equivalent comparison-crate layout for the five-, seven- and four-bit benchmark fields.
    #[bitfield]
    #[derive(Clone, Copy)]
    pub struct State {
        /// Upper five bits of the packed state.
        pub a: B5,

        /// Middle seven bits.
        pub b: B7,

        /// Low four bits.
        pub c: B4,
    }
}

fn bench_pack(c: &mut Criterion) {
    let mut g = c.benchmark_group("pack");
    g.bench_function("bnb", |bn| {
        bn.iter(|| {
            BitsState::new()
                .with_a(u5::new(black_box(2)))
                .with_b(u7::new(black_box(42)))
                .with_c(u4::new(black_box(2)))
        });
    });
    g.bench_function("bitbybit", |bn| {
        bn.iter(|| {
            bb::State::default()
                .with_a(bb::u5::new(black_box(2)))
                .with_b(bb::u7::new(black_box(42)))
                .with_c(bb::u4::new(black_box(2)))
        });
    });
    g.bench_function("modular_bitfield", |bn| {
        bn.iter(|| {
            mb::State::new()
                .with_a(black_box(2))
                .with_b(black_box(42))
                .with_c(black_box(2))
        });
    });
    g.bench_function("handwritten", |bn| {
        bn.iter(|| {
            let a = black_box(2u16);
            let b = black_box(42u16);
            let c = black_box(2u16);
            ((a & 0x1F) << 11) | ((b & 0x7F) << 4) | (c & 0xF)
        });
    });
    g.finish();
}

fn bench_unpack(c: &mut Criterion) {
    let bits_s = BitsState::new()
        .with_a(u5::new(2))
        .with_b(u7::new(42))
        .with_c(u4::new(2));
    let bb_s = bb::State::default()
        .with_a(bb::u5::new(2))
        .with_b(bb::u7::new(42))
        .with_c(bb::u4::new(2));
    let mb_s = mb::State::new().with_a(2).with_b(42).with_c(2);
    let raw: u16 = 0x1002 | (42 << 4);

    // `black_box` goes on the input *inside* the measured closure, for every implementation
    // alike: applied once outside, the value is a loop-invariant the optimizer folds, and the
    // bench times an empty iteration instead of the field reads.
    let mut g = c.benchmark_group("unpack");
    g.bench_function("bnb", |bn| {
        bn.iter(|| {
            let s = black_box(bits_s);
            u16::from(s.a().value()) + u16::from(s.b().value()) + u16::from(s.c().value())
        });
    });
    g.bench_function("bitbybit", |bn| {
        bn.iter(|| {
            let s = black_box(bb_s);
            u16::from(s.a().value()) + u16::from(s.b().value()) + u16::from(s.c().value())
        });
    });
    g.bench_function("modular_bitfield", |bn| {
        bn.iter(|| {
            let s = black_box(mb_s);
            u16::from(s.a()) + u16::from(s.b()) + u16::from(s.c())
        });
    });
    g.bench_function("handwritten", |bn| {
        bn.iter(|| {
            let v = black_box(raw);
            ((v >> 11) & 0x1F) + ((v >> 4) & 0x7F) + (v & 0xF)
        });
    });
    g.finish();
}

fn bench_bytes_roundtrip(c: &mut Criterion) {
    let bits_s = BitsState::from_raw(0x12AC);
    let mb_s = mb::State::from_bytes([0x12, 0xAC]);

    let mut g = c.benchmark_group("bytes_roundtrip");
    g.bench_function("bnb", |bn| {
        bn.iter(|| BitsState::from_be_bytes(black_box(black_box(bits_s).to_be_bytes())));
    });
    g.bench_function("modular_bitfield", |bn| {
        bn.iter(|| mb::State::from_bytes(black_box(black_box(mb_s).into_bytes())));
    });
    g.finish();
}

/// Open four-bit discriminator for comparing enum conversion with integer access.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u4)]
enum Code {
    /// Named representation of raw 0.
    A,

    /// Named representation of raw 1.
    B,

    /// Named representation of raw 2.
    C,

    /// Preserves remaining four-bit discriminator values.
    #[catch_all]
    Other(u4),
}

fn bench_primitives(c: &mut Criterion) {
    let mut g = c.benchmark_group("primitives");
    g.bench_function("bnb_uint_new", |bn| bn.iter(|| u5::new(black_box(17))));
    g.bench_function("arbitrary_int_new", |bn| {
        bn.iter(|| bb::u5::new(black_box(17)));
    });
    g.bench_function("bnb_enum_decode", |bn| {
        bn.iter(|| <Code as bnb::Bits>::from_bits(black_box(9)));
    });
    g.bench_function("bnb_enum_encode", |bn| {
        let v = Code::Other(u4::new(9));
        bn.iter(|| <Code as bnb::Bits>::into_bits(black_box(v)));
    });
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default();
    targets = bench_pack, bench_unpack, bench_bytes_roundtrip, bench_primitives
}
criterion_main!(benches);
