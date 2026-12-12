//! `BufSeekReader` is observably `SeekReader`: over the same bytes and layout, any sequence
//! of seeks and reads (any width, any bit offset, past the end, after an error) returns the
//! same values, the same errors, and the same cursor. `SeekReader` is the reference — it
//! re-seeks absolutely before every read, so it cannot be fooled by stale position state.
//! Every read starting within the input is also checked against the in-memory `BitReader`, which shares
//! neither reader's I/O path, so a bug common to both seek readers still fails.
//!
//! The second property widens that to the whole ladder for the operations every `Source`
//! shares: a forward sequence of reads returns the same values and cursors from
//! `StreamBitReader`, `BufSource`, `SeekReader`, `BufSeekReader` and `BitBuf` as from
//! `BitReader`, in all four bit-order x byte-order layouts.
#![cfg(feature = "std")]

mod property {

    use bnb::{
        BitBuf, BitError, BitOrder, BitReader, BufSeekReader, BufSource, ByteOrder, Layout,
        SeekReader, Source, StreamBitReader,
    };
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;
    use std::io::Cursor;

    #[test]
    fn short_reads_report_the_available_bits_and_do_not_advance() {
        fn check(mut reader: impl Source) {
            reader.seek_to_bit(3).unwrap();
            let err = reader.read_bits(16).unwrap_err();
            assert_eq!(
                err.kind,
                bnb::ErrorKind::UnexpectedEof {
                    needed: 16,
                    remaining: 5
                }
            );
            assert_eq!(reader.bit_pos(), 3);
            assert_eq!(reader.read_bits(5).unwrap(), 31);
            reader.seek_to_bit(9).unwrap();
            assert_eq!(reader.read_bits(0).unwrap(), 0);
            assert_eq!(reader.bit_pos(), 9);
        }
        check(SeekReader::new(Cursor::new([0xff])));
        check(BufSeekReader::new(Cursor::new([0xff])));
    }

    /// One step against both readers.
    #[derive(Clone, Debug)]
    enum Op {
        /// Seek to a bit offset, taken modulo the file's bit length plus a tail past the end.
        Seek(usize),

        /// A raw read of any width, including the rejected `> 128`.
        Bits(u32),

        /// Read a 16-bit integer in the selected byte order.
        U16,

        /// Read a 32-bit integer in the selected byte order.
        U32,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            any::<usize>().prop_map(Op::Seek),
            (0u32..=130).prop_map(Op::Bits),
            Just(Op::U16),
            Just(Op::U32),
        ]
    }

    fn layout() -> impl Strategy<Value = Layout> {
        (any::<bool>(), any::<bool>()).prop_map(|(msb, big)| Layout {
            bit: if msb { BitOrder::Msb } else { BitOrder::Lsb },
            byte: if big {
                ByteOrder::Big
            } else {
                ByteOrder::Little
            },
        })
    }

    /// Deterministic file contents from a seed (lengths span several 8 KiB buffers).
    fn bytes(len: usize, mut seed: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                seed.to_be_bytes()[0]
            })
            .collect()
    }

    fn apply<S: Source>(src: &mut S, op: &Op, bit_len: usize) -> Result<u128, BitError> {
        match *op {
            Op::Seek(raw) => src.seek_to_bit(raw % (bit_len + 64)).map(|()| 0),
            Op::Bits(n) => src.read_bits(n),
            Op::U16 => src.read::<u16>().map(u128::from),
            Op::U32 => src.read::<u32>().map(u128::from),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn buf_seek_reader_matches_seek_reader(
            len in 0usize..20_000,
            seed in any::<u64>(),
            layout in layout(),
            ops in prop::collection::vec(op(), 1..64),
        ) {
            let data = bytes(len, seed);
            let data_ref = data.clone();
            let mut reference = SeekReader::with_layout(Cursor::new(data.clone()), layout);
            let mut candidate = BufSeekReader::with_layout(Cursor::new(data), layout);
            for (i, op) in ops.iter().enumerate() {
                let at = reference.bit_pos();
                let expected = apply(&mut reference, op, len * 8);
                // Only seek readers can begin past the end. In bounds, compare
                // all reads against the independent slice oracle, including EOF.
                if !matches!(op, Op::Seek(_)) && at <= len * 8 {
                    let mut oracle = BitReader::with_layout(&data_ref, layout);
                    oracle.seek_to_bit(at).expect("the read started in bounds");
                    let independent = apply(&mut oracle, op, len * 8);
                    prop_assert_eq!(&expected, &independent, "step {} ({:?}) disagrees with BitReader", i, op);
                }
                let actual = apply(&mut candidate, op, len * 8);
                prop_assert_eq!(&actual, &expected, "step {} ({:?}) diverged", i, op);
                prop_assert_eq!(candidate.bit_pos(), reference.bit_pos(), "cursor diverged at step {}", i);
            }
        }
    }

    /// A forward-only step: the subset of [`Op`] every `Source` supports (no seek), weighted
    /// towards raw reads of any legal width so most steps leave the cursor mid-byte.
    fn forward_op() -> impl Strategy<Value = Op> {
        prop_oneof![
            8 => (0u32..=128).prop_map(Op::Bits),
            1 => Just(Op::U16),
            1 => Just(Op::U32),
        ]
    }

    const LAYOUTS: [Layout; 4] = [
        Layout {
            bit: BitOrder::Msb,
            byte: ByteOrder::Big,
        },
        Layout {
            bit: BitOrder::Msb,
            byte: ByteOrder::Little,
        },
        Layout {
            bit: BitOrder::Lsb,
            byte: ByteOrder::Big,
        },
        Layout {
            bit: BitOrder::Lsb,
            byte: ByteOrder::Little,
        },
    ];

    /// One step on `src`: its value (`None` on any error — the readers name running out of
    /// input differently, by design) and the cursor it leaves.
    fn step<S: Source>(src: &mut S, op: &Op, bit_len: usize) -> (Option<u128>, usize) {
        let value = apply(src, op, bit_len).ok();
        (value, src.bit_pos())
    }

    proptest! {
        // A fixed seed: the same sequences on every run and every machine.
        #![proptest_config(ProptestConfig {
            cases: 256,
            rng_seed: RngSeed::Fixed(0x6269_7473_616e_6462),
            ..ProptestConfig::default()
        })]

        #[test]
        fn every_reader_returns_the_same_bits_for_a_forward_read_sequence(
            len in 0usize..512,
            seed in any::<u64>(),
            ops in prop::collection::vec(forward_op(), 1..48),
        ) {
            let data = bytes(len, seed);
            let bit_len = len * 8;
            for layout in LAYOUTS {
                let mut reference = BitReader::with_layout(&data, layout);
                let mut stream = StreamBitReader::with_layout(&data[..], layout);
                let mut buf_source =
                    BufSource::with_capacity_and_layout(&data[..], 64 * 1024, layout);
                let mut seek = SeekReader::with_layout(Cursor::new(&data), layout);
                let mut buf_seek = BufSeekReader::with_layout(Cursor::new(&data), layout);
                let mut bit_buf = BitBuf::new().with_layout(layout);
                bit_buf.push(&data).expect("an unbounded buffer accepts any push");

                for (i, op) in ops.iter().enumerate() {
                    let (expected, expected_pos) = step(&mut reference, op, bit_len);
                    let candidates = [
                        ("StreamBitReader", step(&mut stream, op, bit_len)),
                        ("BufSource", step(&mut buf_source, op, bit_len)),
                        ("SeekReader", step(&mut seek, op, bit_len)),
                        ("BufSeekReader", step(&mut buf_seek, op, bit_len)),
                        ("BitBuf", step(&mut bit_buf, op, bit_len)),
                    ];
                    for (name, (value, pos)) in candidates {
                        prop_assert_eq!(
                            value, expected,
                            "{} disagrees with BitReader at step {} ({:?}), {:?}", name, i, op, layout
                        );
                        if expected.is_some() {
                            prop_assert_eq!(
                                pos, expected_pos,
                                "{} cursor diverged at step {} ({:?}), {:?}", name, i, op, layout
                            );
                        }
                    }
                    // A failed read may have consumed input on the forward-only reader, so
                    // the sequence ends at the first failure.
                    if expected.is_none() {
                        break;
                    }
                }
            }
        }
    }
}
