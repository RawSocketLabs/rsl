//! `ctx` ergonomics: `ctx` is **decode-only** (a `#[bin(ctx(...))]` type gets a plain
//! `BitEncode`/`to_bytes` unless its write side actually reads a ctx param), the generated
//! `…Ctx` struct has a positional `new`, and a variant `Vec` field can carry per-element
//! `ctx`.

mod macro_ {

    use bnb::{BitError, Sink, Source, bin};

    /// A later wire field cannot shadow context used by the preceding child.
    #[bin(big, ctx(key: u8))]
    #[derive(Debug, PartialEq)]
    struct LaterKey {
        /// Child uses the external key before the stored key has been read.
        #[br(ctx { key })]
        child: Masked,

        /// This key only affects fields declared after it.
        key: u8,
    }

    /// A previous wire field supplies the key for both codec directions.
    #[bin(big, ctx(key: u8))]
    #[derive(Debug, PartialEq)]
    struct EarlierKey {
        /// Shadows the external context for the next field.
        key: u8,

        /// Its write expression must resolve the same key as its read expression.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |v: &u8| *v ^ key)]
        value: u8,
    }

    #[test]
    fn stored_context_names_shadow_only_after_their_declaration() {
        let later = LaterKey::decode_with_exact(&[0xaa, 1], LaterKeyCtx::new(0)).unwrap();
        assert_eq!(later.to_bytes_with(LaterKeyCtx::new(0)).unwrap(), [0xaa, 1]);
        let earlier = EarlierKey::decode_with_exact(&[1, 0xaa], EarlierKeyCtx::new(0)).unwrap();
        assert_eq!(earlier.to_bytes().unwrap(), [1, 0xaa]);
    }

    /// The local closure parameter is unrelated to the external decode count.
    #[bin(big, ctx(v: u8))]
    struct ClosureLocal {
        /// External context is used only for the read count.
        #[br(count = v)]
        data: Vec<u8>,

        /// A local parameter called v does not require encoding context.
        #[br(map = |x: u8| x)]
        #[bw(map = |v: &u8| *v)]
        tail: u8,
    }

    #[test]
    fn closure_locals_do_not_force_encode_context() {
        let value = ClosureLocal::decode_with_exact(&[42], ClosureLocalCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [42]);
    }

    /// Matching a variant binds all stored fields, regardless of wire order.
    #[bin(big, ctx(key: u8))]
    #[derive(Debug, PartialEq)]
    enum VariantKeys {
        /// Context stays external until the later key is decoded.
        #[bin(magic = 1u8)]
        Later {
            /// Keyed elements all precede the stored key.
            #[brw(count_prefix = u8)]
            #[br(ctx { key })]
            values: Vec<Masked>,

            /// Must not supply context to earlier fields.
            key: u8,
        },

        /// An earlier field supplies its value through the match binding.
        #[bin(magic = 2u8)]
        Earlier {
            /// This value supersedes the external context.
            key: u8,

            /// The alias uses the child context's parameter name.
            #[br(ctx { key })]
            value: Masked,
        },
    }

    #[test]
    fn variant_and_vector_context_resolve_in_wire_order() {
        for bytes in [&[1, 2, 0xaa, 0xbb, 1][..], &[2, 1, 0xaa][..]] {
            let value = VariantKeys::decode_with_exact(bytes, VariantKeysCtx::new(0)).unwrap();
            assert_eq!(value.to_bytes_with(VariantKeysCtx::new(0)).unwrap(), bytes);
        }
    }

    macro_rules! identity {
        ($name:ident) => {
            $name
        };
    }

    /// Namespaced function names are not free context variables.
    mod functions {
        /// Return the wire value without borrowing external state.
        #[expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "a bw(map) callback takes a field reference"
        )]
        pub(super) fn key(value: &u8) -> u8 {
            *value
        }
    }

    /// Local bindings and path tails cannot add a context requirement.
    #[bin(big, ctx(key: u8))]
    struct LocalScopes {
        /// Only the decoder uses the external key.
        #[br(count = key)]
        bytes: Vec<u8>,

        /// The local shadows context only after its initializer.
        #[bw(map = |value: &u8| { let key = *value; identity!(key) })]
        block: u8,

        /// Match guards see the pattern binding.
        #[bw(map = |value: &u8| match Some(*value) {
            Some(key) if key != 0 => key,
            _ => 0,
        })]
        matching: u8,

        /// The then branch sees the conditional pattern binding.
        #[bw(map = |value: &u8| { let mut out = 0; if let Some(key) = Some(*value) { out = key; } out })]
        conditional: u8,

        /// Loop patterns are scoped to their body.
        #[bw(map = |value: &u8| { let mut out = 0; for key in [*value, 0] { out ^= key; } out })]
        looping: u8,

        /// A module member called key does not read external key.
        #[bw(map = functions::key)]
        qualified: u8,
    }

    #[test]
    fn local_patterns_and_qualified_paths_leave_encoding_context_free() {
        let value =
            LocalScopes::decode_with_exact(&[3, 3, 3, 3, 3], LocalScopesCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [3, 3, 3, 3, 3]);
    }

    /// The key on the right of the initializer still names external context.
    #[bin(big, ctx(key: u8))]
    struct InitializerScope {
        /// Decode and encode use the incremented external key.
        #[br(map = |raw: u8| raw ^ key.wrapping_add(1))]
        #[bw(map = |value: &u8| { let key = key.wrapping_add(1); *value ^ identity!(key) })]
        value: u8,
    }

    #[test]
    fn a_shadowing_initializer_can_read_external_context() {
        let value =
            InitializerScope::decode_with_exact(&[0xaa], InitializerScopeCtx::new(4)).unwrap();
        assert_eq!(
            value.to_bytes_with(InitializerScopeCtx::new(4)).unwrap(),
            [0xaa]
        );
    }

    /// A child's read-side context is bypassed by its custom writer.
    #[bin(big, ctx(key: u8))]
    struct CustomForward {
        /// This override only writes the stored bytes.
        #[br(ctx { len = key })]
        #[bw(write_with = |value: &Sized, writer: &mut _| Sink::write_bytes(writer, &value.data))]
        child: Sized,
    }

    #[test]
    fn custom_writers_do_not_forward_read_only_context() {
        let value = CustomForward::decode_with_exact(&[42], CustomForwardCtx::new(1)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [42]);
    }

    /// An identifier-only macro needs the same external binding as an ordinary expression.
    #[bin(big, ctx(key: u8))]
    struct MacroContext {
        /// Opaque macro syntax is preserved using a local alias.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| *value ^ identity!(key))]
        value: u8,
    }

    #[test]
    fn opaque_macro_context_is_bound_without_rewriting_its_tokens() {
        let value = MacroContext::decode_with_exact(&[0xaa], MacroContextCtx::new(4)).unwrap();
        assert_eq!(
            value.to_bytes_with(MacroContextCtx::new(4)).unwrap(),
            [0xaa]
        );
    }

    /// Borrowed macro reads must share an owned external value across fields.
    #[bin(big, ctx(key: Vec<u8>))]
    struct BorrowedMacros {
        /// The macro observes the same key without consuming it.
        #[br(map = |raw: u8| raw ^ u8::try_from(key.len()).unwrap())]
        #[bw(map = |v: &u8| *v ^ u8::try_from(identity!(key).len()).unwrap())]
        first: u8,

        /// Statement macros must resolve to the same hygienic context local.
        #[br(map = |raw: u8| raw ^ u8::try_from(key.len()).unwrap())]
        #[bw(map = |v: &u8| {
            assert_ne!(key.as_slice(), [] as [u8; 0]);
            *v ^ u8::try_from(identity!(key).len()).unwrap()
        })]
        second: u8,
    }

    #[test]
    fn repeated_macro_reads_can_borrow_non_copy_context() {
        let value =
            BorrowedMacros::decode_with_exact(&[0xaa, 0xbb], BorrowedMacrosCtx::new(vec![7]))
                .unwrap();
        assert_eq!(
            value
                .to_bytes_with(BorrowedMacrosCtx::new(vec![7]))
                .unwrap(),
            [0xaa, 0xbb]
        );
    }

    /// Explicit local function bindings take precedence over external parameters.
    #[bin(big, ctx(key: u8))]
    struct LocalFunction {
        /// External key is only a decode count.
        #[br(count = key)]
        bytes: Vec<u8>,

        /// The function is visible even before its declaration.
        #[bw(map = |v: &u8| { fn key(v: u8) -> u8 { v } key(*v) })]
        value: u8,
    }

    #[test]
    fn local_function_bindings_do_not_capture_context() {
        let value = LocalFunction::decode_with_exact(&[42], LocalFunctionCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [42]);
    }

    /// Struct shorthand must retain both field spelling and resolved value.
    struct KeyValue {
        key: u8,
    }

    /// A shorthand literal captures external context.
    #[bin(big, ctx(key: u8))]
    struct LiteralContext {
        /// Literal construction is part of the wire conversion.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |v: &u8| *v ^ KeyValue { key }.key)]
        value: u8,
    }

    #[test]
    fn struct_shorthand_preserves_the_resolved_context_binding() {
        let value = LiteralContext::decode_with_exact(&[0xaa], LiteralContextCtx::new(4)).unwrap();
        assert_eq!(
            value.to_bytes_with(LiteralContextCtx::new(4)).unwrap(),
            [0xaa]
        );
    }

    /// A stored owned key must be borrowed by opaque macro aliases.
    #[bin(big, ctx(key: Vec<u8>))]
    struct StoredMacroKey {
        /// Stored key supersedes context for the following value.
        #[brw(count_prefix = u8)]
        key: Vec<u8>,

        /// Indexing works through either a Vec or a borrowed Vec.
        #[br(map = |raw: u8| raw ^ key[0])]
        #[bw(map = |value: &u8| *value ^ identity!(key)[0])]
        value: u8,
    }

    #[test]
    fn opaque_macros_borrow_owned_stored_fields() {
        let value =
            StoredMacroKey::decode_with_exact(&[1, 7, 0xaa], StoredMacroKeyCtx::new(vec![]))
                .unwrap();
        assert_eq!(value.to_bytes().unwrap(), [1, 7, 0xaa]);
    }

    macro_rules! bind_key {
        ($name:ident) => {
            let $name = 7u8;
        };
    }

    /// A macro may introduce a new local that shadows an earlier field.
    #[bin(big, ctx(key: u8))]
    struct MacroRebinding {
        /// The macro's local value supersedes this stored value.
        key: u8,

        /// Both callbacks use the macro-defined local.
        #[br(map = |raw: u8| { bind_key!(key); raw ^ key })]
        #[bw(map = |value: &u8| { bind_key!(key); *value ^ key })]
        value: u8,
    }

    #[test]
    fn statement_macro_rebindings_are_visible_to_following_expressions() {
        let value =
            MacroRebinding::decode_with_exact(&[1, 0xaa], MacroRebindingCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [1, 0xaa]);
    }

    /// Canonical encoding uses the preceding reserved key's canonical value.
    #[bin(big, ctx(key: u8))]
    #[derive(Clone)]
    struct CanonicalKey {
        /// The canonical key is zero.
        #[reserved]
        key: u8,

        /// Both directions use the preceding key field.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| *value ^ key)]
        value: u8,
    }

    #[test]
    fn canonical_context_uses_the_value_written_to_the_wire() {
        let value = CanonicalKey::decode_with_exact(&[5, 15], CanonicalKeyCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [5, 15]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 10]);
        assert_eq!(
            value.clone().to_canonical().to_bytes().unwrap(),
            value.to_canonical_bytes().unwrap()
        );
    }

    /// Canonical helpers need temporary bindings used by stored calculations.
    #[bin(big, ctx(key: u8))]
    struct CanonicalTemp {
        /// Temporary key supersedes the unused external parameter.
        #[br(temp)]
        #[bw(calc = 1u8)]
        key: u8,

        /// Its wire conversion uses the temporary key.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| *value ^ key)]
        value: u8,

        /// Canonical helpers recompute this from the same temporary.
        #[bw(calc = key)]
        check: u8,
    }

    #[test]
    fn canonical_helpers_replay_intervening_temporaries() {
        let value =
            CanonicalTemp::decode_with_exact(&[1, 0xaa, 3], CanonicalTempCtx::new(0)).unwrap();
        assert_eq!(value.canonical_diff(), ["check"]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [1, 0xaa, 1]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [1, 0xaa, 1]);
    }

    /// A stored calculation must survive replay of a similarly named temporary.
    #[bin(big, no_builder)]
    struct CanonicalCollision {
        /// Memorized before the temporary.
        #[bw(calc = 1u8)]
        x: u8,

        /// Adding underscores to x alone must not alias this field.
        #[bw(calc = 4u8)]
        x_: u8,

        /// Same spelling as the generator's old local for x.
        #[br(temp)]
        #[bw(calc = 2u8)]
        __bnb_canon_x: u8,

        /// Forces replay of the temporary.
        #[bw(calc = __bnb_canon_x)]
        y: u8,
    }

    #[test]
    fn canonical_replay_keeps_each_stored_calculation() {
        let value = CanonicalCollision { x: 0, x_: 0, y: 0 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [1, 4, 2, 2]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [1, 4, 2, 2]);
    }

    /// Use a machine-sized key so a substituted cursor would also type-check.
    #[bin(big, ctx(key: usize))]
    #[derive(Debug, PartialEq)]
    struct Keyed {
        /// Only the low byte of the key masks this value.
        #[br(map = |raw: u8| raw ^ key.to_le_bytes()[0])]
        #[bw(map = |value: &u8| *value ^ key.to_le_bytes()[0])]
        value: u8,
    }

    /// The progress check must not capture the caller's key.
    #[bin(big, ctx(__bnb_start: usize))]
    #[derive(Debug, PartialEq)]
    struct Forwarded {
        /// Two distinct cursor positions, one constant key.
        #[br(count = 2, ctx { key = __bnb_start })]
        rows: Vec<Keyed>,
    }

    #[test]
    fn counted_children_keep_external_context_in_both_directions() {
        let value = Forwarded {
            rows: vec![Keyed { value: 42 }, Keyed { value: 8 }],
        };
        assert_eq!(value.to_bytes_with(ForwardedCtx::new(7)).unwrap(), [45, 15]);
        assert_eq!(
            Forwarded::decode_with_exact(&[45, 15], ForwardedCtx::new(7)).unwrap(),
            value
        );
    }

    /// The local can be absent and a type import need not bind a value.
    #[bin(big)]
    struct CanonicalFallback {
        /// Only the conditional expression needs this temporary.
        #[br(temp)]
        #[bw(calc = 3u8)]
        tag: u8,

        /// Only the renamed type expression needs this temporary.
        #[br(temp)]
        #[bw(calc = 5u8)]
        code: u8,

        /// The conditional binding is compiled out.
        #[br(assert(tag == 3))]
        #[bw(calc = { #[r#cfg(any())] let tag = 7u8; tag })]
        first: u8,

        /// The renamed primitive is in a different namespace.
        #[br(assert(code == 5))]
        #[bw(calc = { use core::primitive::u8 as code; let n: code = 1; n + code })]
        second: u8,
    }

    #[test]
    fn canonical_replay_keeps_value_bindings_across_conditional_and_type_names() {
        let value = CanonicalFallback {
            first: 0,
            second: 0,
        };
        assert_eq!(value.to_canonical_bytes().unwrap(), [3, 5, 3, 6]);
        assert_eq!(value.canonical_diff(), ["first", "second"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [3, 5, 3, 6]);
    }

    /// The selector name must not become a second input slice parameter.
    #[bin(big, ctx(bytes: u8), tag = bytes)]
    #[derive(Debug, PartialEq)]
    enum ByteSelector {
        /// The payload is separate from the tag.
        #[bin(tag = 1)]
        Value(u8),
    }

    #[test]
    fn selector_and_input_bytes_have_distinct_bindings() {
        assert_eq!(
            ByteSelector::decode_tagged(1, &[42]).unwrap(),
            ByteSelector::Value(42)
        );
    }

    /// Implicit captures inside a format literal still read external context.
    #[bin(big, ctx(key: u8))]
    struct FormatCapture {
        /// The assertion's diagnostic names a context value.
        #[bw(map = |value: &u8| { assert!(key != 0, "bad key {key}"); *value })]
        value: u8,
    }

    /// A format-only use also requires context.
    #[bin(big, ctx(key: u8))]
    struct FormatOnlyCapture {
        /// Context is used exclusively by an implicitly captured formatting argument.
        #[bw(map = |value: &u8| { let text = format!("{key}"); assert_ne!(text, ""); *value })]
        value: u8,
    }

    #[test]
    fn implicit_format_captures_retain_normal_rust_bindings() {
        let value = FormatCapture::decode_with_exact(&[42], FormatCaptureCtx::new(1)).unwrap();
        assert_eq!(value.to_bytes_with(FormatCaptureCtx::new(1)).unwrap(), [42]);
        let value =
            FormatOnlyCapture::decode_with_exact(&[42], FormatOnlyCaptureCtx::new(1)).unwrap();
        assert_eq!(
            value.to_bytes_with(FormatOnlyCaptureCtx::new(1)).unwrap(),
            [42]
        );
    }

    /// Byte sequence requiring an external length only for decoding. Its encoder takes no
    /// context.
    #[bin(big, ctx(len: u8))]
    #[derive(Debug, PartialEq)]
    struct Sized {
        /// Bytes counted by the decode context and encoded directly from the stored vector.
        #[br(count = len)]
        data: Vec<u8>,
    }

    #[test]
    fn ctx_decode_only_means_plain_encode() {
        let s = Sized {
            data: vec![1, 2, 3],
        };
        // Encode is plain — no context needed on the write path.
        assert_eq!(s.to_bytes().unwrap(), [1, 2, 3]);
        // Decode still needs the context; build it positionally with `new`.
        assert_eq!(
            Sized::decode_with_exact(&[1, 2, 3], SizedCtx::new(3)).unwrap(),
            s
        );
    }

    /// One-byte value masked using the context key in both directions, so encoding requires
    /// `encode_with`.
    #[bin(big, ctx(key: u8))]
    #[derive(Debug, PartialEq)]
    struct Masked {
        /// Unmasked value stored after applying the context key.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |v: &u8| *v ^ key)] // encode: mask — the wire value depends on `key`
        value: u8,
    }

    #[test]
    fn encode_that_reads_ctx_keeps_encode_with() {
        let m = Masked { value: 0x0F };
        let bytes = m.to_bytes_with(MaskedCtx::new(0xFF)).unwrap();
        assert_eq!(bytes, [0xF0]); // 0x0F ^ 0xFF
        assert_eq!(
            Masked::decode_with_exact(&bytes, MaskedCtx::new(0xFF)).unwrap(),
            m
        );
    }

    // A ctx-reading encode via a `write_with` *custom writer* (a capturing closure) — the body
    // scan keeps `encode_with`, where a `calc`/`map`-only check would miss it and miscompile.
    fn unmask<S: Source>(r: &mut S, key: u8) -> Result<u8, BitError> {
        Ok(r.read::<u8>()? ^ key)
    }

    /// Equivalent masked value handled by custom reader and writer functions.
    #[bin(big, ctx(key: u8))]
    #[derive(Debug, PartialEq)]
    struct Custom {
        /// Unmasked value returned by the custom reader.
        #[br(parse_with = |r| unmask(r, key))]
        #[bw(write_with = |v: &u8, w: &mut _| Sink::write(w, *v ^ key))]
        value: u8,
    }

    #[test]
    fn encode_reading_ctx_via_write_with() {
        let c = Custom { value: 0x0F };
        assert_eq!(c.to_bytes_with(CustomCtx::new(0xFF)).unwrap(), [0xF0]);
        assert_eq!(
            Custom::decode_with_exact(&[0xF0], CustomCtx::new(0xFF)).unwrap(),
            c
        );
    }

    /// Grid cell sized by its parent and decoded as an element of a variant’s context-dependent
    /// vector.
    #[bin(big, ctx(width: u8))]
    #[derive(Debug, PartialEq)]
    struct Cell {
        /// Exactly the number of bytes specified by the width context.
        #[br(count = width)]
        bytes: Vec<u8>,
    }

    /// Frame that forwards the same width to every cell.
    #[bin(big)]
    #[derive(Debug, PartialEq)]
    enum Grid {
        /// Sequence of equal-width cells.
        #[bin(magic = 1u8)]
        Rows {
            /// Number of bytes per cell.
            width: u8,

            /// Temporary wire count recomputed from the number of cells.
            #[br(temp)]
            #[bw(calc = u8::try_from(cells.len()).unwrap())]
            count: u8,

            /// Cells decoded using the same width.
            #[br(count = count, ctx { width })]
            cells: Vec<Cell>,
        },
    }

    #[test]
    fn per_variant_ctx_on_a_vec_field() {
        let g = Grid::Rows {
            width: 2,
            cells: vec![
                Cell {
                    bytes: vec![0xAA, 0xBB],
                },
                Cell {
                    bytes: vec![0xCC, 0xDD],
                },
            ],
        };
        let bytes = [0x01, 0x02, 0x02, 0xAA, 0xBB, 0xCC, 0xDD]; // magic, width, count, 2 cells
        assert_eq!(g.to_bytes().unwrap(), bytes);
        assert_eq!(Grid::decode_exact(&bytes).unwrap(), g);
    }

    /// A Copy alias must behave exactly like its primitive representation.
    type ScalarKey = u8;

    /// Scalar aliases inside opaque macros retain their value type.
    #[bin(big, ctx(key: u8))]
    struct ScalarMacro {
        /// Earlier key shadows external context.
        key: ScalarKey,

        /// The macro result must be a scalar, rather than a reference.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| { let mask: u8 = identity!(key); *value ^ mask })]
        value: u8,
    }

    /// A temporary value carries normalized context to a stored calculation.
    #[bin(big, ctx(key: u8))]
    struct CanonicalThroughTemp {
        /// Normalized before computing the temporary.
        #[reserved]
        key: u8,

        /// The canonical key must be used by both helper paths.
        #[br(temp)]
        #[bw(calc = key)]
        tag: u8,

        /// Canonical value depends transitively on the normalized key.
        #[bw(calc = tag)]
        check: u8,
    }

    /// Unrelated fallible encoder calculations stay out of infallible helpers.
    #[bin(big)]
    struct FallibleTemp {
        /// This encoder-only expression may propagate an error.
        #[br(temp)]
        #[bw(calc = Ok::<u8, BitError>(1)?)]
        tag: u8,

        /// This alone gives the type a canonical representation.
        #[reserved]
        #[br(assert(tag == 1))]
        pad: u8,
    }

    /// Opaque macro projections keep their original field spelling.
    #[bin(big, ctx(key: u8))]
    struct CanonicalMacroProjection {
        /// Canonicalized independently of the raw field projection.
        #[reserved]
        key: u8,

        /// The projection in the macro still addresses the actual field.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| { let _ = format!("{}", self.key); *value ^ key })]
        value: u8,
    }

    #[test]
    fn scalar_macros_and_canonical_temporaries_keep_wire_semantics() {
        let value = ScalarMacro::decode_with_exact(&[1, 0xaa], ScalarMacroCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [1, 0xaa]);
        let value = CanonicalThroughTemp { key: 5, check: 9 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 0, 0]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [0, 0, 0]);
        let value = FallibleTemp { pad: 5 };
        assert_eq!(value.canonical_diff(), ["pad"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [1, 0]);
        let value = CanonicalMacroProjection { key: 5, value: 10 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 10]);
    }

    /// A canonical reserved temporary remains visible to later callbacks.
    #[bin(big, ctx(key: u8))]
    struct ReservedTempContext {
        /// The canonical path both writes and binds zero.
        #[reserved]
        #[br(temp)]
        #[bw(calc = 5u8)]
        key: u8,

        /// Uses the temporary rather than external context.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| *value ^ key)]
        value: u8,
    }

    #[test]
    fn reserved_temporary_context_is_bound_on_the_canonical_path() {
        let value = ReservedTempContext { value: 10 };
        assert_eq!(value.to_bytes().unwrap(), [5, 15]);
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 10]);
        assert!(value.is_canonical());
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [5, 15]);
    }

    /// Stored calculations see normalized preceding context fields.
    #[bin(big, ctx(key: u8))]
    struct CanonicalDirect {
        /// Canonicalized before the check is computed.
        #[reserved]
        key: u8,

        /// The bare name denotes the normalized earlier key.
        #[bw(calc = key)]
        check: u8,
    }

    /// A reserved temporary cuts off dependencies on its verbatim calculation.
    #[bin(big)]
    struct ReservedCutsDependency {
        /// The fallible calculation is unnecessary for canonical memory helpers.
        #[br(temp)]
        #[bw(calc = Ok::<u8, BitError>(1)?)]
        tag: u8,

        /// Its canonical constant does not depend on tag.
        #[reserved]
        #[br(temp)]
        #[bw(calc = tag)]
        key: u8,

        /// Depends only on the canonical zero.
        #[bw(calc = key)]
        #[br(assert(tag == 1 && key == 1))]
        check: u8,
    }

    #[test]
    fn canonical_calculations_use_only_effective_dependencies() {
        let value = CanonicalDirect { key: 5, check: 9 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 0]);
        let canonical = value.to_canonical();
        assert!(canonical.is_canonical());
        assert_eq!(canonical.to_bytes().unwrap(), [0, 0]);
        let value = ReservedCutsDependency { check: 9 };
        assert_eq!(value.canonical_diff(), ["check"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [1, 1, 0]);
    }

    /// Implicit captures see the canonical binding under the caller's hygiene.
    #[bin(big, ctx(key: u8))]
    struct CanonicalFormatCapture {
        /// Written and normalized before the check calculation.
        #[reserved]
        key: u8,

        /// Format capture resolves through the original field spelling.
        #[bw(calc = format!("{key}").parse::<u8>().unwrap())]
        check: u8,
    }

    #[test]
    fn canonical_memory_helpers_support_implicit_format_captures() {
        let value = CanonicalFormatCapture { key: 5, check: 9 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 0]);
        assert_eq!(value.canonical_diff(), ["key", "check"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [0, 0]);
    }

    /// A memoized non-Copy field can shadow decode-only context.
    #[bin(big, ctx(key: u8))]
    struct CanonicalOwnedMemo {
        /// The canonical value is retained until final construction.
        #[brw(ignore)]
        #[bw(calc = Vec::<u8>::new())]
        key: Vec<u8>,

        /// The sole wire field is independent of context.
        value: u8,
    }

    #[test]
    fn canonical_helpers_do_not_move_owned_memoized_bindings_early() {
        let value = CanonicalOwnedMemo {
            key: vec![1],
            value: 42,
        };
        assert_eq!(value.canonical_diff(), ["key"]);
        let canonical = value.to_canonical();
        assert_eq!(canonical.key, [] as [u8; 0]);
        assert_eq!(canonical.to_bytes().unwrap(), [42]);
    }

    /// Names imported by a glob belong to the compiler's lexical scope.
    mod glob_values {
        /// The deliberately lowercase name collides with context.
        #[allow(non_upper_case_globals)]
        pub(super) const key: u8 = 7;

        /// A grouped explicit import alongside the glob.
        pub(super) fn marker() -> u8 {
            0
        }
    }

    /// A glob can import other names while retaining the enclosing key.
    mod other_glob_values {
        /// Extra zero leaves the independent XOR oracle unchanged.
        pub(super) const EXTRA: u8 = 0;
    }

    /// An imported key overrides the earlier stored key in both directions.
    #[bin(big, ctx(key: u8))]
    struct GlobKey {
        /// This field remains the enclosing key when the glob is unrelated.
        key: u8,

        /// The grouped glob imports a different key.
        #[br(map = |raw: u8| { #[allow(clippy::wildcard_imports)] use glob_values::{marker, *}; raw ^ key ^ marker() })]
        #[bw(map = |value: &u8| { #[allow(clippy::wildcard_imports)] use glob_values::{marker, *}; *value ^ key ^ marker() })]
        imported: u8,

        /// This glob does not replace the stored key.
        #[br(map = |raw: u8| { #[allow(clippy::wildcard_imports)] use other_glob_values::*; raw ^ key ^ EXTRA })]
        #[bw(map = |value: &u8| { #[allow(clippy::wildcard_imports)] use other_glob_values::*; *value ^ key ^ EXTRA })]
        retained: u8,
    }

    #[test]
    fn glob_imports_resolve_inside_their_original_block() {
        let value = GlobKey::decode_with_exact(&[1, 0xaa, 0xbb], GlobKeyCtx::new(0)).unwrap();
        assert_eq!((value.imported, value.retained), (0xad, 0xba));
        assert_eq!(value.to_bytes().unwrap(), [1, 0xaa, 0xbb]);
    }

    /// Stored enum keys retain the same borrowed form in expressions and macros.
    #[bin(big, ctx(key: u8))]
    enum ScalarVariantKey {
        /// A stored key shadows external context for both following fields.
        #[bin(magic = 1u8)]
        Value {
            /// Key already read before the mappings.
            key: u8,

            /// A conversion explicitly dereferences the borrowed match binding.
            #[br(map = |raw: u16| raw ^ u16::from(key))]
            #[bw(map = |value: &u16| *value ^ u16::from(*key))]
            typed: u16,

            /// Existing writers may explicitly dereference the match binding.
            #[br(map = |raw: u16| raw ^ u16::from(key))]
            #[bw(map = |value: &u16| { assert!(*key != 0); *value ^ u16::from(*(key)) })]
            legacy: u16,
        },
    }

    #[test]
    fn stored_enum_context_fields_keep_scalar_and_legacy_mapping_forms() {
        let bytes = [1, 1, 0, 0xaa, 0, 0xbb];
        let value =
            ScalarVariantKey::decode_with_exact(&bytes, ScalarVariantKeyCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), bytes);
    }

    /// Raw declaration and plain references name the same external context.
    #[bin(big, ctx(r#key: u8))]
    struct RawDeclaredContext {
        /// Macro spelling must remain exactly the caller's spelling.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| { assert_eq!(stringify!(key), "key"); *value ^ key })]
        value: u8,
    }

    /// Plain declaration and raw references also name the same context.
    #[bin(big, ctx(key: u8))]
    struct RawUsedContext {
        /// Reverse spelling must not change opaque macro tokens either.
        #[br(map = |raw: u8| raw ^ r#key)]
        #[bw(map = |value: &u8| { assert_eq!(stringify!(r#key), "r#key"); *value ^ r#key })]
        value: u8,
    }

    /// Genuine keyword names must stay raw in emitted Rust.
    #[bin(big, ctx(r#type: u8))]
    struct KeywordContext {
        /// A keyword cannot be emitted as an ordinary identifier.
        #[br(map = |raw: u8| raw ^ r#type)]
        #[bw(map = |value: &u8| *value ^ r#type)]
        value: u8,
    }

    #[test]
    fn raw_and_plain_context_names_select_the_same_encode_api() {
        let bytes = [0xaa];
        let value =
            RawDeclaredContext::decode_with_exact(&bytes, RawDeclaredContextCtx::new(1)).unwrap();
        assert_eq!(
            value.to_bytes_with(RawDeclaredContextCtx::new(1)).unwrap(),
            bytes
        );
        let value = RawUsedContext::decode_with_exact(&bytes, RawUsedContextCtx::new(1)).unwrap();
        assert_eq!(
            value.to_bytes_with(RawUsedContextCtx::new(1)).unwrap(),
            bytes
        );
        let value = KeywordContext::decode_with_exact(&bytes, KeywordContextCtx::new(1)).unwrap();
        assert_eq!(
            value.to_bytes_with(KeywordContextCtx::new(1)).unwrap(),
            bytes
        );
    }

    /// Local bindings shadow the same name regardless of raw token spelling.
    #[bin(big, ctx(key: u8))]
    struct RawLocalShadow {
        /// Only decode needs the external count.
        #[br(count = key)]
        bytes: Vec<u8>,

        /// Raw use of a plain closure parameter is not a context read.
        #[bw(map = |key: &u8| *r#key)]
        closure: u8,

        /// A raw local also shadows plain references inside opaque macros.
        #[bw(map = |value: &u8| { let r#key = *value; identity!(key) })]
        local: u8,
    }

    #[test]
    fn raw_local_shadowing_keeps_encoding_context_free() {
        let value =
            RawLocalShadow::decode_with_exact(&[42, 43], RawLocalShadowCtx::new(0)).unwrap();
        assert_eq!(value.to_bytes().unwrap(), [42, 43]);
    }

    /// An earlier stored raw key supersedes plain external context.
    #[bin(big, ctx(key: u8))]
    struct RawStoredContext {
        /// Same Rust binding as the context parameter.
        r#key: u8,

        /// Source lookup uses the plain spelling.
        #[br(ctx { key })]
        value: Masked,
    }

    /// A later raw field cannot shadow an earlier external reference.
    #[bin(big, ctx(r#key: u8))]
    struct RawLaterContext {
        /// Raw/plain aliasing must still honor declaration order.
        #[br(ctx { key = key })]
        value: Masked,

        /// The field and context parameter are one logical name.
        key: u8,
    }

    #[test]
    fn raw_stored_context_names_obey_wire_declaration_order() {
        let earlier =
            RawStoredContext::decode_with_exact(&[1, 0xaa], RawStoredContextCtx::new(0)).unwrap();
        assert_eq!(earlier.to_bytes().unwrap(), [1, 0xaa]);
        let later =
            RawLaterContext::decode_with_exact(&[0xaa, 1], RawLaterContextCtx::new(0)).unwrap();
        assert_eq!(
            later.to_bytes_with(RawLaterContextCtx::new(0)).unwrap(),
            [0xaa, 1]
        );
    }

    /// Variant patterns and vector forwarding use the same logical name lookup.
    #[bin(big, ctx(key: u8))]
    enum RawVariantContext {
        /// Raw earlier field supplies each child's key.
        #[bin(magic = 1u8)]
        Earlier {
            /// Shadows the plain external declaration.
            r#key: u8,

            /// Plain source names the raw stored field.
            #[brw(count_prefix = u8)]
            #[br(ctx { key })]
            items: Vec<Masked>,
        },

        /// A raw external reference precedes the later plain stored field.
        #[bin(magic = 2u8)]
        Later {
            /// Alias spelling must not select the future stored key.
            #[brw(count_prefix = u8)]
            #[br(ctx { key = r#key })]
            items: Vec<Masked>,

            /// Does not affect the already-decoded items.
            key: u8,
        },
    }

    #[test]
    fn raw_variant_vector_forwarding_obeys_field_order() {
        for wire in [&[1, 1, 1, 0xaa][..], &[2, 1, 0xaa, 1][..]] {
            let value =
                RawVariantContext::decode_with_exact(wire, RawVariantContextCtx::new(0)).unwrap();
            assert_eq!(
                value.to_bytes_with(RawVariantContextCtx::new(0)).unwrap(),
                wire
            );
        }
    }

    /// Canonical temporary dependency discovery ignores optional raw spelling.
    #[bin(big, ctx(r#key: u8))]
    struct RawCanonicalTemp {
        /// Normalized before the temporary is calculated.
        #[reserved]
        key: u8,

        /// Raw name is referenced plainly by the stored calculation.
        #[br(temp)]
        #[bw(calc = r#key)]
        r#tag: u8,

        /// Both canonical paths must replay the temporary.
        #[bw(calc = tag)]
        check: u8,
    }

    #[test]
    fn raw_canonical_temporaries_keep_helper_and_wire_results_equal() {
        let value = RawCanonicalTemp { key: 5, check: 9 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [0, 0, 0]);
        assert_eq!(value.canonical_diff(), ["key", "check"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [0, 0, 0]);
    }

    /// Type-only local names do not shadow value-namespace context.
    #[bin(big, ctx(key: u8))]
    struct TypeNamespaceContext {
        /// A record struct has no bare value constructor.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| {
            /// A record declaration occupies only the type namespace.
            #[allow(non_camel_case_types, dead_code)]
            struct key {
                /// A field distinguishes this from a value constructor.
                value: u8,
            }
            *value ^ key
        })]
        record: u8,
    }

    /// An import cannot prove that the external value name is hidden.
    #[bin(big, ctx(key: u8))]
    struct ImportedTypeContext {
        /// An imported primitive occupies only the type namespace.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| {
            use core::primitive::u8 as key;
            let _: key = 0;
            *value ^ key
        })]
        imported: u8,
    }

    #[test]
    fn type_namespace_items_do_not_hide_value_context() {
        let bytes = [0xaa];
        let record =
            TypeNamespaceContext::decode_with_exact(&bytes, TypeNamespaceContextCtx::new(1))
                .unwrap();
        assert_eq!(record.record, 0xab);
        assert_eq!(
            record
                .to_bytes_with(TypeNamespaceContextCtx::new(1))
                .unwrap(),
            bytes
        );
        let imported =
            ImportedTypeContext::decode_with_exact(&bytes, ImportedTypeContextCtx::new(1)).unwrap();
        assert_eq!(imported.imported, 0xab);
        assert_eq!(
            imported
                .to_bytes_with(ImportedTypeContextCtx::new(1))
                .unwrap(),
            bytes
        );
    }

    /// Configuration may remove items, locals or closure parameters.
    #[bin(big, ctx(key: u8))]
    struct ConditionalBindings {
        /// The false cfg leaves the outer value key visible.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| { #[r#cfg(any())] const key: u8 = 7; *value ^ key })]
        item: u8,
    }

    /// Conditional locals may disappear independently of conditional items.
    #[bin(big, ctx(key: u8))]
    struct ConditionalLocalBinding {
        /// A conditional local cannot prove that context is hidden.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| { #[r#cfg_attr(all(), cfg(any()))] let key = 7u8; *value ^ key })]
        local: u8,
    }

    /// Conditional closure parameters may not bind the candidate name.
    #[bin(big, ctx(key: u8))]
    struct ConditionalClosureBinding {
        /// Exactly one closure parameter exists in this configuration.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |#[cfg(any())] &key, #[cfg(all())] value: &u8| *value ^ key)]
        closure: u8,
    }

    #[test]
    fn conditional_bindings_cannot_hide_required_external_context() {
        let bytes = [0xaa];
        let item =
            ConditionalBindings::decode_with_exact(&bytes, ConditionalBindingsCtx::new(1)).unwrap();
        assert_eq!(
            item.to_bytes_with(ConditionalBindingsCtx::new(1)).unwrap(),
            bytes
        );
        let local =
            ConditionalLocalBinding::decode_with_exact(&bytes, ConditionalLocalBindingCtx::new(1))
                .unwrap();
        assert_eq!(
            local
                .to_bytes_with(ConditionalLocalBindingCtx::new(1))
                .unwrap(),
            bytes
        );
        let closure = ConditionalClosureBinding::decode_with_exact(
            &bytes,
            ConditionalClosureBindingCtx::new(1),
        )
        .unwrap();
        assert_eq!(
            closure
                .to_bytes_with(ConditionalClosureBindingCtx::new(1))
                .unwrap(),
            bytes
        );
    }

    /// A known value import can make a fallible temporary unnecessary.
    mod canonical_values {
        /// Same spelling as the unrelated encoder temporary.
        #[allow(non_upper_case_globals)]
        pub(super) const tag: u8 = 7;
    }

    /// Context-use conservatism must not change canonical temporary dependencies.
    #[bin(big)]
    struct ImportedCanonicalValue {
        /// Needed only by the actual encoder.
        #[br(temp)]
        #[bw(calc = Ok::<u8, BitError>(1)?)]
        raw: u8,

        /// A dependency can be fallible even without a local question mark.
        #[br(temp)]
        #[br(assert(raw == 1))]
        #[bw(calc = raw)]
        tag: u8,

        /// The imported value hides the temporary on the canonical helper path.
        #[br(assert(tag == 1))]
        #[bw(calc = { #[cfg(all())] use canonical_values::tag; tag })]
        check: u8,
    }

    #[test]
    fn canonical_value_imports_do_not_replay_unneeded_fallible_temporaries() {
        let value = ImportedCanonicalValue { check: 9 };
        assert_eq!(value.to_canonical_bytes().unwrap(), [1, 1, 7]);
        assert_eq!(value.canonical_diff(), ["check"]);
        assert_eq!(value.to_canonical().to_bytes().unwrap(), [1, 1, 7]);
    }
    /// Ambiguous inner scopes still fall back to the preceding stored value.
    #[bin(big, ctx(key: u8))]
    struct StoredNamespaceContext {
        /// Supplies a scalar value before the mappings.
        key: u8,

        /// The type import does not hide the value namespace.
        #[br(map = |raw: u16| raw ^ u16::from(key))]
        #[bw(map = |value: &u16| {
            use core::primitive::u8 as key;
            let _: key = 0;
            *value ^ u16::from(key)
        })]
        imported: u16,

        /// A removed local leaves the preceding stored field visible.
        #[br(map = |raw: u16| raw ^ u16::from(key))]
        #[bw(map = |value: &u16| {
            #[cfg(any())] let key = 7u8;
            *value ^ u16::from(key)
        })]
        conditional: u16,
    }

    #[test]
    fn stored_values_keep_their_type_across_ambiguous_inner_scopes() {
        let bytes = [1, 0, 0xaa, 0, 0xbb];
        let value =
            StoredNamespaceContext::decode_with_exact(&bytes, StoredNamespaceContextCtx::new(0))
                .unwrap();
        assert_eq!(value.to_bytes().unwrap(), bytes);
    }

    /// Unrelated imports must not replace an ordinary non-Copy projection.
    #[bin(big, ctx(key: u8))]
    struct OwnedNamespaceContext {
        /// Equality can borrow this owned place without changing its operand type.
        #[brw(count_prefix = u8)]
        key: Vec<u8>,

        /// Only Ordering is imported; key must remain the ordinary field projection.
        #[br(map = |raw: u8| raw ^ u8::from(key == vec![7]))]
        #[bw(map = |value: &u8| {
            use core::cmp::Ordering;
            let _ = Ordering::Equal;
            let equal = key == vec![7];
            #[cfg(any())] let key = 7u8;
            *value ^ u8::from(equal)
        })]
        value: u8,
    }

    #[test]
    fn unrelated_imports_preserve_non_copy_operand_places() {
        let bytes = [1, 7, 0xaa];
        let value =
            OwnedNamespaceContext::decode_with_exact(&bytes, OwnedNamespaceContextCtx::new(0))
                .unwrap();
        assert_eq!(value.to_bytes().unwrap(), bytes);
    }
    /// Conditional attributes may belong to a struct-pattern field.
    #[bin(big, ctx(key: u8))]
    struct ConditionalPatternField {
        /// Removing the pattern field leaves the outer value context visible.
        #[br(map = |raw: u8| raw ^ key)]
        #[bw(map = |value: &u8| {
            let KeyValue { #[cfg(any())] key, .. } = KeyValue { key: 7 };
            *value ^ key
        })]
        value: u8,
    }

    #[test]
    fn conditional_struct_pattern_fields_cannot_hide_required_context() {
        let bytes = [0xaa];
        let value =
            ConditionalPatternField::decode_with_exact(&bytes, ConditionalPatternFieldCtx::new(1))
                .unwrap();
        assert_eq!(
            value
                .to_bytes_with(ConditionalPatternFieldCtx::new(1))
                .unwrap(),
            bytes
        );
    }
}
