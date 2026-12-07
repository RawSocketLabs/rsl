//! `#[try_str]`: a `Debug`-rendering hint — render a byte-buffer field as a string when it is
//! valid UTF-8, else as hex bytes (all-or-nothing, never lossy). Rendering only; the codec is
//! unaffected.

mod macro_ {

    use bnb::{bin, u4};

    /// Counted bytes with a text hint for debug output.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Msg {
        /// Identifier preceding the name length.
        id: u8,

        /// Byte length recomputed from the name on write.
        #[br(temp)]
        #[bw(calc = u8::try_from(self.name.len()).unwrap())]
        len: u8,

        /// Name bytes displayed as text when suitable.
        #[br(count = len)]
        #[try_str]
        name: Vec<u8>,
    }

    #[test]
    fn valid_utf8_renders_as_string() {
        let m = Msg {
            id: 1,
            name: b"hello".to_vec(),
        };
        let dbg = format!("{m:?}");
        assert!(dbg.contains(r#"name: "hello""#), "got: {dbg}");
        // The codec is unaffected — it still round-trips the raw bytes.
        assert_eq!(Msg::decode_exact(&m.to_bytes().unwrap()).unwrap(), m);
    }

    #[test]
    fn invalid_utf8_falls_back_to_hex_bytes() {
        let m = Msg {
            id: 1,
            name: vec![0xDE, 0xAD, 0xBE, 0xEF],
        };
        let dbg = format!("{m:?}");
        assert!(dbg.contains("name: [de, ad, be, ef]"), "got: {dbg}");
        assert_eq!(Msg::decode_exact(&m.to_bytes().unwrap()).unwrap(), m);
    }

    /// Canonical frame combining a reserved nibble with a label exposed through `#[try_str]`.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    struct Frame {
        /// Leading version nibble.
        version: u4,

        /// Reserved nibble with canonical value zero.
        #[reserved]
        rsv: u4,

        /// Number of label bytes, recomputed when encoding.
        #[br(temp)]
        #[bw(calc = u8::try_from(self.label.len()).unwrap())]
        len: u8,

        /// Label bytes used by the debug formatter.
        #[br(count = len)]
        #[try_str]
        label: Vec<u8>,
    }

    #[test]
    fn try_str_in_a_canonical_struct() {
        let f = Frame::builder()
            .version(u4::new(1))
            .label(b"hi".to_vec())
            .build()
            .unwrap();
        let dbg = format!("{f:?}");
        assert!(dbg.contains(r#"label: "hi""#), "got: {dbg}");
        // The `#[br(temp)]` length field is not stored, so it never appears in Debug.
        assert!(!dbg.contains("len"), "temp field must stay hidden: {dbg}");
    }

    /// Tagged record whose note payload uses adaptive string formatting in Debug. Other fields
    /// retain their usual formatting.
    #[bin(big)]
    #[derive(Debug, PartialEq, Eq, Clone)]
    enum Packet {
        /// Counted note body following discriminator 1.
        #[bin(magic = 0x01u8)]
        Note {
            /// Length computed from the note text.
            #[br(temp)]
            #[bw(calc = u8::try_from(text.len()).unwrap())]
            len: u8,

            /// Note bytes shown as text when suitable.
            #[br(count = len)]
            #[try_str]
            text: Vec<u8>,
        },

        /// Empty payload following discriminator 2.
        #[bin(magic = 0x02u8)]
        Ping,
    }

    #[test]
    fn try_str_on_an_enum_variant_field() {
        let text = Packet::Note {
            text: b"ok".to_vec(),
        };
        assert!(
            format!("{text:?}").contains(r#"text: "ok""#),
            "got: {text:?}"
        );

        let binary = Packet::Note {
            text: vec![0xC0, 0xDE],
        };
        assert!(
            format!("{binary:?}").contains("text: [c0, de]"),
            "got: {binary:?}"
        );

        // Other variants render unchanged.
        assert_eq!(format!("{:?}", Packet::Ping), "Ping");

        // Codec is unaffected.
        assert_eq!(
            Packet::decode_exact(&text.to_bytes().unwrap()).unwrap(),
            text
        );
    }
}
