//! `#[derive(bnb::Builder)]` — a required-by-default builder.
//!
//! The infix `with_*` setters are infallible and start from an all-zero value, so a
//! field you forget is silently zero. The builder closes that gap: every field is
//! **required** unless opted out, and `build()` returns an error naming the first
//! unset one.
//!
//! Builders also normalize enum aliases automatically: `Other(2)` becomes the
//! named variant for discriminant 2. Unknown codes remain unknown. This runs after
//! required/default fields are resolved and before the `validate` hook. Setters
//! only store their arguments; missing-field precedence is unchanged.
//!
//! ```
//! use bnb::{bitfield, u4};
//!
//! #[bitfield(u16, bits = msb)]
//! #[builder]
//! #[derive(Clone, Copy)]
//! struct State {
//!     opcode: u4,
//!     flags: u8,
//!     rcode: u4,
//! }
//!
//! let s = State::builder()
//!     .opcode(u4::new(2))
//!     .flags(0)
//!     .rcode(u4::new(3))
//!     .build()
//!     .unwrap();
//! assert_eq!(s.opcode().value(), 2);
//! ```
//!
//! Forget a required field and `build()` tells you which — at run time, by name:
//!
//! ```
//! # use bnb::{bitfield, u4, BuilderError};
//! # #[bitfield(u16, bits = msb)] #[builder] #[derive(Clone, Copy, Debug)]
//! # struct State { opcode: u4, flags: u8, rcode: u4 }
//! let err = State::builder().opcode(u4::new(2)).rcode(u4::new(3)).build().unwrap_err();
//! assert_eq!(err, BuilderError::MissingField("flags"));
//! assert_eq!(err.field(), Some("flags"));
//! ```
//!
//! # Opting a field out: `#[builder(default)]`
//!
//! Mark a field optional with `#[builder(default)]` (uses `Default::default()` if
//! unset) or `#[builder(default = expr)]` (uses `expr`):
//!
//! ```
//! use bnb::{bitfield, u4};
//!
//! #[bitfield(u16, bits = msb)]
//! #[builder]
//! #[derive(Clone, Copy)]
//! struct State {
//!     opcode: u4,
//!     #[builder(default)]            // 0 if unset
//!     flags: u8,
//!     #[builder(default = u4::new(1))] // a custom default if unset
//!     rcode: u4,
//! }
//!
//! let s = State::builder().opcode(u4::new(2)).build().unwrap(); // flags + rcode defaulted
//! assert_eq!(s.flags(), 0);
//! assert_eq!(s.rcode().value(), 1);
//! ```
//!
//! # Choosing a builder entry point
//!
//! Use `#[derive(bnb::Builder)]` for a plain struct. A named `#[bin]` struct
//! already generates a builder. For a packed bitfield, place `#[builder]` following
//! `#[bitfield(...)]` so the macro sees the logical fields before packing them.
//!
//! ```
//! use bnb::{bitfield, u4};
//! #[bitfield(u8, bits = msb)]   // consumes the builder marker
//! #[builder]
//! #[derive(Clone, Copy)]
//! struct Nibble { hi: u4, lo: u4 }
//! assert_eq!(Nibble::builder().hi(u4::new(0xA)).lo(u4::new(0xB)).build().unwrap().hi().value(), 0xA);
//! ```
//!
//! In a `#[bin]` message the builder is generated for you and is where the
//! [`validate`](super::directives) soundness hook runs — see
//! [`bin_codec`](super::bin_codec).
//!
//! # Domain-specific validation errors
//!
//! With `#[builder(error = Error)]`, `build()` assembles the fields and
//! calls the value's `validate()`. Missing fields and validation failures use the domain error.
//!
//! ```
//! use bnb::BuilderError;
//!
//! #[derive(bnb::Builder, Debug)]
//! #[builder(error = Error)]
//! struct Interval { start: u16, end: u16 }
//!
//! #[derive(Debug, PartialEq)]
//! enum Error { Field(BuilderError), Reversed }
//!
//! impl From<BuilderError> for Error {
//!     fn from(err: BuilderError) -> Self { Self::Field(err) }
//! }
//!
//! impl Interval {
//!     fn validate(&self) -> Result<(), Error> {
//!         if self.start > self.end { Err(Error::Reversed) } else { Ok(()) }
//!     }
//! }
//!
//! let reversed = || Interval::builder().start(4).end(2);
//! assert_eq!(reversed().build().unwrap_err(), Error::Reversed);
//! assert_eq!(Interval::builder().start(4).build().unwrap_err(),
//!            Error::Field(BuilderError::missing_field("end")));
//! ```
//!
//! Use `#[builder(custom_build)]` to supply custom build methods around private
//! `assemble()`. Both forms work on plain structs, packed bitfields and named
//! `#[bin]` structs. A `read_only` struct needs an explicit container
//! `#[builder]` marker to generate a builder and apply field setter options.
//!
//! # Packed widths
//!
//! Ordinary packed setters mask values to their slot. Use
//! `#[builder(validate_widths)]` on a `#[bitfield]` to reject a value that
//! would lose bits in an explicit width or range. Validation runs after
//! resolving missing fields and defaults, before packing. Raw `with_*` and
//! `set_*` retain their masking behavior. A custom `#[view]` conversion owns
//! its own range policy and cannot be combined with this option.
//!
//! ```
//! #[bnb::bitfield(u8)]
//! #[builder(validate_widths)]
//! #[derive(Clone, Copy)]
//! struct Level { #[bits(3)] value: u8 }
//! assert!(Level::builder().value(7).build().is_ok());
//! assert!(Level::builder().value(8).build().is_err());
//! ```
//!
//! # Customizing setters
//!
//! A generated setter normally uses the field name and the type's visibility.
//! Use `#[builder(setter = "name")]` to rename it. Add `private` to keep the
//! method in the defining module, where a public wrapper can delegate to it.
//! Use `#[builder(skip_setter)]` to omit the method entirely. The builder still
//! stores the field and resolves its default or reports it missing by its field name.
//!
//! ```
//! #[derive(bnb::Builder)]
//! struct Frame {
//!     #[builder(private, setter = "raw_payload")]
//!     payload: Vec<u8>,
//!     #[builder(default = 1, skip_setter)]
//!     version: u8,
//! }
//!
//! impl FrameBuilder {
//!     pub fn payload(self, bytes: &[u8]) -> Self {
//!         self.raw_payload(bytes.to_vec())
//!     }
//! }
//!
//! let frame = Frame::builder().payload(b"abc").build()?;
//! assert_eq!(frame.payload, b"abc");
//! assert_eq!(frame.version, 1);
//! # Ok::<(), bnb::BuilderError>(())
//! ```
//!
//! These options work on plain structs, named `#[bin]` messages and packed
//! bitfields. A setter name must be a single Rust identifier, such as `"r#type"`,
//! distinct from the builder's other generated methods. `skip_setter` conflicts
//! with both `private` and `setter`. Supply a default or set the builder's
//! `Option` field in a custom method when omitting a required setter.
//!
//! # Stateful domain builders
//!
//! Use `#[builder(state = Initial)]` when the state of construction controls
//! which methods a caller can use. `builder()` and `Default` create the initial
//! state. Field setters work in every state and preserve its value. Define transitions
//! around the private `map_state` helper and expose a finish for each permitted state.
//! The private `assemble()` resolves fields and returns the value with its state.
//!
//! ```
//! use bnb::BuilderError;
//!
//! #[derive(Default)]
//! struct Unnamed;
//! struct Named(String);
//!
//! #[derive(bnb::Builder)]
//! #[builder(state = Unnamed)]
//! struct Channel { number: u8 }
//!
//! impl ChannelBuilder<Unnamed> {
//!     fn named(self, name: String) -> ChannelBuilder<Named> {
//!         self.map_state(|_| Named(name))
//!     }
//! }
//!
//! impl ChannelBuilder<Named> {
//!     fn build(self) -> Result<(Channel, String), BuilderError> {
//!         let (channel, Named(name)) = self.assemble()?;
//!         Ok((channel, name))
//!     }
//! }
//!
//! let (channel, name) = Channel::builder().named("local".into()).number(3).build()?;
//! assert_eq!((channel.number, name.as_str()), (3, "local"));
//! # Ok::<(), BuilderError>(())
//! ```
//!
//! # Alias normalization boundaries
//!
//! [`NormalizeEnumAliases`](crate::NormalizeEnumAliases) traverses ordinary stored
//! fields in `#[bin]` structs/enums and plain `Builder` structs, recursively
//! through `Vec<T>`, `Option<T>`, and `[T; N]` when their elements support it.
//! Type aliases work. Packed bitfields already retain only bits, so their getters
//! already reconstruct named variants. No field annotation or opt-out is needed.
//!
//! Opaque handwritten types get no new trait bounds. Struct-level mapped/codec
//! newtypes do not receive a generated traversal; a wrapper can explicitly implement
//! the trait. Field-level `map`/`try_map`/`parse_with`/`write_with` directives (either
//! direction), `ignore`, `temp`, and read/write `calc` fields are excluded even if
//! their type implements it. Put custom traversal in a wrapper used as an ordinary
//! field, not behind a field-level callback. Shared references, arbitrary wrappers,
//! and containers other than those listed are not automatically traversed.
//!
//! This is a construction behavior change, including for standalone `Builder`:
//! Rust variant equality may change, but enum discriminants do not. Ordinary codecs
//! preserve wire bytes; arbitrary user calculations or mappings referring to a
//! normalized sibling can observe its new variant. Audit such callbacks when upgrading.
//! Normalization makes an extra in-place collection pass, even before a validator
//! rejects an oversized collection; it neither allocates nor changes order or length.
//!
//! Direct construction, later mutation, decode, encode, and immutable `validate()`
//! remain unchanged. Validators must still defend against aliases introduced outside
//! builders. Alias normalization does not repair reserved fields or derived lengths;
//! canonical encoding remains a separate operation.
//!
//! For an explicit operation, use `value.normalize_enum_aliases()` to mutate in
//! place or `value.into_normalized_enum_aliases()` to consume and return the value.
//! Import [`NormalizeEnumAliases`](crate::NormalizeEnumAliases) to call either.
//! The consuming form adds no allocation and needs neither `Clone` nor `Copy`;
//! use `.clone().into_normalized_enum_aliases()` explicitly to retain an owned
//! original. For a `Copy` enum, an immutable validator can compare
//! `method.into_normalized_enum_aliases() == Method::Named` without changing the
//! stored variant. See the trait method's executable ownership examples.
//!
//! Dispatch is generated at concrete field types, preserving the existing macro
//! generic-parameter limitations. A handwritten generic wrapper must use an explicit
//! `T: NormalizeEnumAliases` bound to recurse; the internal fallback cannot discover
//! implementations later at monomorphization.
