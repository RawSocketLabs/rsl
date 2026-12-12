//! DNS compression permissions and compile-time builder states.
//!
//! A fixed literal policy and an explicit pointer are incompatible on the validated path.
//! Runtime-selected policies use the same checks when the value is built.
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Name};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let _ = Name::builder().literal_only().pointer(p).build();
//! ```
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Name};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let _ = Name::builder().pointer(p).never_compress().build();
//! ```
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Label};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let _ = Label::builder().pointer(p).literal_only().build();
//! ```
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Label};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let _ = Label::builder().never_compress().pointer(p).build();
//! ```
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Message, Name, NameSlot};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let name = Name::builder().pointer(p);
//! let builder = Message::builder().literal_only().pointer_name(NameSlot::Question(0), name).unwrap();
//! let _ = builder.build();
//! ```
//!
//! ```compile_fail,E0599
//! use dns::{CompressionPointer, Message, Name, NameSlot};
//! let p = CompressionPointer::builder(12).build().unwrap();
//! let name = Name::builder().pointer(p);
//! let builder = Message::builder().pointer_name(NameSlot::Question(0), name).unwrap();
//! let _ = builder.never_compress().build();
//! ```
//!

/// Permissions for emitting a pointer and for later names to target this suffix.
/// Combining policies takes the most restrictive permission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompressionPolicy {
    /// Permit both substitution and use as a target.
    #[default]
    Allow,

    /// Emit literal octets and allow later references to them.
    LiteralOnly,

    /// Emit literal octets and exclude this suffix from the target dictionary.
    Never,
}

/// The builder's compression permission is determined at runtime.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flexible;

/// The builder statically requires literal output.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiteralOutput;

/// The builder has no statically requested pointer.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPointer;

/// The builder has a statically requested pointer.
#[derive(Clone, Copy, Debug, Default)]
pub struct WithPointer;

/// Combinations of builder states that permit ordinary validated construction.
pub trait Compatible {}
impl Compatible for (Flexible, NoPointer) {}
impl Compatible for (Flexible, WithPointer) {}
impl Compatible for (LiteralOutput, NoPointer) {}
