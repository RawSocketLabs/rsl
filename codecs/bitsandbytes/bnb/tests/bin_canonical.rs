//! In-memory canonicalization helpers, generated alongside `to_canonical_bytes` when a
//! message has a `reserved` or non-`temp` `calc` field:
//!   * `to_canonical(self) -> Self` — reserved → spec value, `calc` → recomputed;
//!   * `canonical_diff(&self) -> Vec<&'static str>` — names of fields that aren't canonical;
//!   * `is_canonical(&self) -> bool`.

mod macro_ {

    use bnb::{EncodeExt, bin, u4};

    /// Message used to compare stored values with their canonical wire representation.
    #[bin(big)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Msg {
        /// Leading four-bit tag.
        tag: u4,

        /// Four reserved bits with canonical value zero.
        #[reserved]
        rsv: u4,

        /// Check byte recomputed as the payload plus one, wrapping at 256.
        #[bw(calc = self.payload.wrapping_add(1))]
        #[builder(default)]
        check: u8,

        /// Byte used to derive the check value.
        payload: u8,
    }

    #[test]
    fn to_canonical_recomputes_calc_and_normalizes_reserved() {
        // A deliberately non-canonical value: reserved bits set, a stale checksum.
        let m = Msg::builder()
            .tag(u4::new(0xA))
            .rsv(u4::new(0xF))
            .check(0x99)
            .payload(0x10)
            .build()
            .unwrap();

        // Verbatim `to_bytes` keeps the bogus values exactly (E1's verbatim contract).
        assert_eq!(m.to_bytes().unwrap(), [0xAF, 0x99, 0x10]);

        // `canonical_diff` names the off fields; `is_canonical` is false.
        let mut diff = m.canonical_diff();
        diff.sort_unstable();
        assert_eq!(diff, ["check", "rsv"]);
        assert!(!m.is_canonical());

        // `to_canonical` produces the canonical form in memory.
        let c = m.clone().to_canonical();
        assert_eq!(c.rsv, u4::new(0)); // reserved → spec value
        assert_eq!(c.check, 0x11); // calc → payload + 1
        assert_eq!(c.tag, u4::new(0xA)); // ordinary fields unchanged
        assert_eq!(c.payload, 0x10);
        assert!(c.is_canonical());
        assert_eq!(c.canonical_diff(), [] as [&str; 0]);

        // The defining identity: `x.to_canonical().to_bytes() == x.to_canonical_bytes()`.
        assert_eq!(c.to_bytes().unwrap(), m.to_canonical_bytes().unwrap());
        assert_eq!(m.to_canonical_bytes().unwrap(), [0xA0, 0x11, 0x10]);
    }

    #[test]
    fn an_already_canonical_value_has_no_diff() {
        let m = Msg::builder()
            .tag(u4::new(0x3))
            .payload(0x20)
            .build()
            .unwrap(); // builder defaults rsv (spec) and omits check entirely
        // The builder default leaves `check` at 0, which is *not* payload+1 (0x21), so the
        // freshly-built value isn't canonical until canonicalized.
        assert_eq!(m.canonical_diff(), ["check"]);
        let c = m.to_canonical();
        assert!(c.is_canonical());
        assert_eq!(c.check, 0x21);
    }

    #[test]
    fn encode_writer_is_verbatim_canonical_via_to_canonical() {
        // The std-writer `encode(w)` is always **verbatim** (== `to_bytes`). The canonical form
        // over a writer is `value.to_canonical().encode(&mut w)`; the Vec methods stay explicit
        // (`to_bytes` verbatim, `to_canonical_bytes` canonical).
        let m = Msg::builder()
            .tag(u4::new(0xA))
            .rsv(u4::new(0xF))
            .check(0x99)
            .payload(0x10)
            .build()
            .unwrap();

        // `encode` writes exactly what's stored — the verbatim form.
        let mut verbatim = Vec::new();
        m.encode(&mut verbatim).unwrap();
        assert_eq!(verbatim, m.to_bytes().unwrap());

        // The canonical form over a writer: encode the canonical copy.
        let mut canonical = Vec::new();
        m.clone().to_canonical().encode(&mut canonical).unwrap();
        assert_eq!(canonical, m.to_canonical_bytes().unwrap());
        assert_ne!(verbatim, canonical); // reserved + stale calc → the two forms differ

        // A decoded value re-encodes byte-for-byte (decode -> encode round-trips).
        let decoded = Msg::decode_exact(&verbatim).unwrap();
        let mut re = Vec::new();
        decoded.encode(&mut re).unwrap();
        assert_eq!(re, verbatim);
    }

    /// Tests that canonicalizing this envelope normalizes its reserved byte and preserves the nested message as stored.
    #[bin(big)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Envelope {
        /// Outer reserved byte with canonical value zero.
        #[reserved]
        rsv: u8,

        /// Nested message with its own reserved and calculated values.
        inner: Msg,
    }

    #[test]
    fn canonical_form_covers_own_fields_and_leaves_nested_messages_as_stored() {
        // The documented contract (DESIGN §5.2): canonicalization is per message, not deep.
        let stale = Msg {
            tag: u4::new(0xA),
            rsv: u4::new(0xF),
            check: 0x99,
            payload: 0x10,
        };
        let envelope = Envelope {
            rsv: 0x7F,
            inner: stale.clone(),
        };

        // The parent's own reserved byte is normalized; the child's bytes go out as stored.
        assert_eq!(
            envelope.to_canonical_bytes().unwrap(),
            [0x00, 0xAF, 0x99, 0x10]
        );
        // The helpers report on the parent's own fields only.
        assert_eq!(envelope.canonical_diff(), ["rsv"]);
        let canonical = envelope.clone().to_canonical();
        assert!(canonical.is_canonical());
        assert_eq!(canonical.inner, stale);

        // A fully canonical encoding comes from canonicalizing the child first.
        let deep = Envelope {
            inner: envelope.inner.to_canonical(),
            ..envelope
        };
        assert_eq!(deep.to_canonical_bytes().unwrap(), [0x00, 0xA0, 0x11, 0x10]);
    }

    #[test]
    fn struct_literal_constructs_from_all_stored_fields() {
        // A struct literal names every stored field (reserved + calc included) — the direct
        // alternative to the builder now that there is no hidden injected field.
        let m = Msg {
            tag: u4::new(0xA),
            rsv: u4::new(0xF),
            check: 0x99,
            payload: 0x10,
        };
        assert_eq!(m.to_bytes().unwrap(), [0xAF, 0x99, 0x10]);

        // Same value as the all-fields-set builder.
        let b = Msg::builder()
            .tag(u4::new(0xA))
            .rsv(u4::new(0xF))
            .check(0x99)
            .payload(0x10)
            .build()
            .unwrap();
        assert_eq!(m, b);
    }
}
