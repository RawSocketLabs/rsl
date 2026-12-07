//! Positioning: forward `pad_*`/`align_*` directives skip bits or
//! align to a byte boundary around a field, with typed amounts from `bnb::prelude`
//! (`4.bits()`, `1.bytes()`). Backward `seek`/`restore_position` need `SeekSource`.

mod macro_ {

    use bnb::prelude::*;
    use bnb::{BitReader, bin, u4};

    /// Frame with explicit padding between a nibble and a byte.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Frame {
        /// Four-bit prefix before the reserved space.
        tag: u4,

        /// Byte following four bits of padding.
        #[br(pad_before = 4.bits())]
        value: u8,

        /// Four-bit trailer ending on a byte boundary, so the requested alignment adds no bits.
        #[br(align_after)]
        trailer: u4,
    }

    #[test]
    fn pad_and_align_round_trip() {
        let f = Frame {
            tag: u4::new(0x5),
            value: 0xAB,
            trailer: u4::new(0x3),
        };
        let bytes = f.to_bytes().unwrap();
        // tag(0101) pad(0000) | value(0xAB) | trailer(0011) pad-to-byte(0000)
        assert_eq!(bytes, [0x50, 0xAB, 0x30]);
        assert_eq!(Frame::decode_exact(&bytes).unwrap(), f);
    }

    /// Two nibbles with exactly eight skipped bits between them.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Spaced {
        /// Nibble before the gap.
        a: u4,

        /// Nibble following eight skipped bits.
        #[br(pad_before = 1.bytes())]
        b: u4,
    }

    #[test]
    fn byte_sized_pad() {
        let f = Spaced {
            a: u4::new(0xA),
            b: u4::new(0xB),
        };
        let bytes = f.to_bytes().unwrap();
        // a(1010) pad-hi(0000) | pad-lo(0000 0000)? -> a at 0..4, pad 4..12, b 12..16
        // byte0 = 1010_0000, byte1 = 0000_1011
        assert_eq!(bytes, [0xA0, 0x0B]);
        assert_eq!(Spaced::decode_exact(&bytes).unwrap(), f);
    }

    /// Padded frame whose gap exceeds 128 bits and requires multiple skips or writes.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct WidePad {
        /// Initial nibble before the wide padding region.
        a: u4,

        /// Nibble after 264 padding bits, requiring three steps of at most 128 bits.
        #[br(pad_before = 33.bytes())]
        b: u4,
    }

    #[test]
    fn a_pad_wider_than_one_read_is_skipped_and_written_whole() {
        let f = WidePad {
            a: u4::new(0xA),
            b: u4::new(0xB),
        };
        let bytes = f.to_bytes().unwrap();
        let mut expected = vec![0u8; 34];
        expected[0] = 0xA0;
        expected[33] = 0x0B;
        assert_eq!(bytes, expected, "all 264 pad bits are written as zero");
        // Set pad bits must still be skipped, every one of them.
        let mut wire = vec![0xFF; 34];
        wire[0] = 0xAF;
        wire[33] = 0xFB;
        let mut r = BitReader::new(&wire);
        assert_eq!(WidePad::decode(&mut r).unwrap(), f);
        assert_eq!(r.bit_pos(), 34 * 8);
    }

    // ── Each directive moves the cursor in *both* directions ─────────────────────────────
    // The decode inputs below carry `1` bits in the padding: a decoder that forgot the
    // directive would read them as the next field (or stop short of them), so the following
    // field's value and the final cursor position are what prove the skip happened.

    /// Frame with a twelve-bit gap following its tag.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct PadAfter {
        /// Four-bit tag followed by twelve reserved bits.
        #[br(pad_after = 12.bits())]
        tag: u4,

        /// Value beginning two bytes into the frame.
        value: u8,
    }

    #[test]
    fn pad_after_is_written_as_zero_bits_before_the_next_field() {
        let f = PadAfter {
            tag: u4::new(0x5),
            value: 0xAB,
        };
        // tag(0101) pad(0000 | 0000 0000) | value(0xAB)
        assert_eq!(f.to_bytes().unwrap(), [0x50, 0x00, 0xAB]);
    }

    #[test]
    fn pad_after_is_skipped_on_decode_so_the_next_field_reads_its_own_bytes() {
        let f = PadAfter::decode_exact(&[0x5F, 0xFF, 0xAB]).unwrap();
        assert_eq!(f.tag, u4::new(0x5));
        assert_eq!(f.value, 0xAB, "value must come from after the 12 pad bits");
    }

    /// Frame aligned immediately after its tag.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct AlignAfter {
        /// Leading nibble padded to the next byte.
        #[br(align_after)]
        tag: u4,

        /// Byte following the aligned tag.
        value: u8,
    }

    #[test]
    fn align_after_pads_the_field_to_a_byte_boundary_on_encode() {
        let f = AlignAfter {
            tag: u4::new(0x5),
            value: 0xAB,
        };
        // tag(0101) align(0000) | value(0xAB)
        assert_eq!(f.to_bytes().unwrap(), [0x50, 0xAB]);
    }

    #[test]
    fn align_after_is_skipped_on_decode_so_the_next_field_starts_byte_aligned() {
        let f = AlignAfter::decode_exact(&[0x5F, 0xAB]).unwrap();
        assert_eq!(f.tag, u4::new(0x5));
        assert_eq!(f.value, 0xAB, "value must start at the byte boundary");
    }

    /// Frame aligned immediately before its value.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct AlignBefore {
        /// Nibble preceding the alignment boundary.
        tag: u4,

        /// Value starting at the next byte boundary.
        #[br(align_before)]
        value: u8,
    }

    #[test]
    fn align_before_pads_to_a_byte_boundary_ahead_of_the_field_on_encode() {
        let f = AlignBefore {
            tag: u4::new(0x5),
            value: 0xAB,
        };
        // tag(0101) align(0000) | value(0xAB)
        assert_eq!(f.to_bytes().unwrap(), [0x50, 0xAB]);
    }

    #[test]
    fn align_before_is_skipped_on_decode_so_the_field_starts_byte_aligned() {
        let f = AlignBefore::decode_exact(&[0x5F, 0xAB]).unwrap();
        assert_eq!(f.tag, u4::new(0x5));
        assert_eq!(f.value, 0xAB, "value must start at the byte boundary");
    }

    #[test]
    fn pad_before_is_skipped_on_decode_even_when_the_pad_bits_are_set() {
        // `Frame`: tag(0101) pad(1111) | value(0xAB) | trailer(0011) align(0000)
        let f = Frame::decode_exact(&[0x5F, 0xAB, 0x30]).unwrap();
        assert_eq!(f.tag, u4::new(0x5));
        assert_eq!(f.value, 0xAB, "value must come from after the 4 pad bits");
    }

    /// Four-byte frame ending in two padding bytes. With no following field to inspect, the
    /// final cursor proves the decoder skipped them.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct TrailingPad {
        /// First data byte.
        value: u8,

        /// Check byte followed by two padding bytes.
        #[br(pad_after = 2.bytes())]
        crc: u8,
    }

    #[test]
    fn trailing_pad_after_is_part_of_the_encoded_footprint() {
        let f = TrailingPad {
            value: 0xAB,
            crc: 0xC7,
        };
        assert_eq!(f.to_bytes().unwrap(), [0xAB, 0xC7, 0x00, 0x00]);
    }

    #[test]
    fn trailing_pad_after_leaves_the_decode_cursor_past_the_padding() {
        let bytes = [0xAB, 0xC7, 0xFF, 0xFF, 0x77];
        let mut r = BitReader::new(&bytes);
        let f = TrailingPad::decode(&mut r).unwrap();
        assert_eq!(
            f,
            TrailingPad {
                value: 0xAB,
                crc: 0xC7
            }
        );
        assert_eq!(r.bit_pos(), 32, "the two pad bytes belong to the message");
        assert_eq!(r.read::<u8>().unwrap(), 0x77);
    }

    #[test]
    fn trailing_align_after_leaves_the_decode_cursor_on_the_byte_boundary() {
        // `Frame` ends tag|pad|value|trailer(4 bits) + `align_after`: 20 bits read, 24 consumed.
        let bytes = [0x50, 0xAB, 0x3F, 0x77];
        let mut r = BitReader::new(&bytes);
        let f = Frame::decode(&mut r).unwrap();
        assert_eq!(f.trailer, u4::new(0x3));
        assert_eq!(
            r.bit_pos(),
            24,
            "the 4 alignment bits belong to the message"
        );
        assert_eq!(r.read::<u8>().unwrap(), 0x77);
    }

    /// Variant payload with padding and alignment directives applied by the enum’s field
    /// encoder.
    #[bin]
    #[derive(Debug, PartialEq, Eq, Clone)]
    enum Tagged {
        /// Payload with both byte padding and sub-byte alignment.
        #[bin(magic = 1u8)]
        Padded {
            /// Payload kind followed by one padding byte.
            #[br(pad_after = 1.bytes())]
            kind: u8,

            /// Four-bit value followed by byte alignment.
            #[br(align_after)]
            nibble: u4,

            /// Final byte after alignment.
            value: u8,
        },
    }

    #[test]
    fn variant_fields_honor_pad_after_and_align_after_in_both_directions() {
        let v = Tagged::Padded {
            kind: 0x22,
            nibble: u4::new(0x9),
            value: 0xAB,
        };
        // magic | kind | pad byte | nibble(1001) align(0000) | value
        assert_eq!(v.to_bytes().unwrap(), [0x01, 0x22, 0x00, 0x90, 0xAB]);
        assert_eq!(
            Tagged::decode_exact(&[0x01, 0x22, 0xFF, 0x9F, 0xAB]).unwrap(),
            v,
            "set pad/alignment bits are discarded, not read as fields"
        );
    }

    /// A directive restated with the same value (two attributes, as a wrapper macro might
    /// stamp them) is the directive once: one pad byte, not two.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq)]
    struct Restated {
        /// Value preceded by one byte of padding despite the repeated directive.
        #[br(pad_before = 1.bytes())]
        #[br(pad_before = 1.bytes())]
        value: u8,
    }

    #[test]
    fn restated_directive_applies_once() {
        assert_eq!(Restated { value: 5 }.to_bytes().unwrap(), [0, 5]);
        assert_eq!(
            Restated::decode_exact(&[0xEE, 5]).unwrap(),
            Restated { value: 5 }
        );
    }
}
