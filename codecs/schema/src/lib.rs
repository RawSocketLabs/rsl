//! Logical schemas for named structs and fixed-width unsigned integers.
//!
//! A graph owns its descriptors. Handles borrow the graph, never an instance
//! of the described type. Node IDs are meaningful only inside that graph.
//! Declared field IDs belong to their enclosing struct and survive renames.
//!
//! Keep the graph alive while using a handle. No value or codec is needed.
//!
//! ```
//! # #[cfg(feature = "derive")] {
//! use schema::{Kind, Schema};
//!
//! #[derive(Schema)]
//! struct Event {
//!     #[field(id = 1, unit = "ms")]
//!     delay: u32,
//! }
//!
//! let graph = Event::schema();
//! let delay = graph.root().field("delay").unwrap();
//! assert_eq!(delay.id(), Some(1));
//! assert_eq!(delay.unit(), Some("ms"));
//! assert_eq!(delay.ty().kind(), Kind::Unsigned(32));
//! assert!(graph.root().representations().is_empty());
//! # }
//! ```
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
extern crate self as schema;

use alloc::vec::Vec;
#[doc(hidden)]
pub use codec_examples::{JsonParser, ParserExamples};
use core::any::TypeId;

#[cfg(feature = "derive")]
pub use schema_macros::{Schema, TryFrom, counted};

/// An unsigned newtype rejected a value below its inclusive minimum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BelowMinimum {
    /// Input before conversion.
    pub value: u128,

    /// Smallest permitted value.
    pub minimum: u128,
}

impl core::fmt::Display for BelowMinimum {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} is below minimum {}", self.value, self.minimum)
    }
}
impl core::error::Error for BelowMinimum {}

/// A type whose logical structure can be inspected without constructing a value.
///
/// Phase one interns static types. Implementations should only describe
/// fields in declaration order, leaving recursion to the graph.
pub trait Schema: Sized + 'static {
    /// Unqualified display name, independent of graph identity.
    const NAME: &'static str;

    /// Stable owner for field numbering.
    const OWNER: &'static str = Self::NAME;

    /// Declaration identity, shared by every concrete instantiation.
    #[doc(hidden)]
    #[must_use]
    fn declaration() -> TypeId {
        TypeId::of::<Self>()
    }

    /// Logical category.
    const KIND: Kind = Kind::Struct;

    /// Consecutive option wrappers for validating generic field mappings.
    #[doc(hidden)]
    const OPTION_DEPTH: usize = 0;

    /// Resolved mappings supplied by participating codecs.
    const REPRESENTATIONS: &'static [Representation] = &[];

    /// Optional compiled reader for JSON example checks, independent of publication.
    #[doc(hidden)]
    const JSON_PARSER: Option<&'static ParserExamples> = None;

    /// Register the fields of this type.
    fn describe(fields: &mut Fields<'_>);

    /// Build an owned graph rooted at this type.
    #[must_use]
    fn schema() -> Graph {
        let mut graph = Graph { nodes: Vec::new() };
        graph.intern::<Self>();
        graph
    }
}

/// Logical category of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// Enum variants with an unknown-tag policy.
    Enum(UnknownPolicy),

    /// Explicit JSON null.
    Null,

    /// A variant without a payload.
    Unit,

    /// A record with named fields.
    Struct,

    /// A named domain value backed by an unsigned primitive.
    Newtype {
        /// Storage width in bits.
        bits: u32,

        /// Declared inclusive lower bound, if any.
        minimum: Option<u128>,
    },

    /// An unsigned integer of the given width in bits.
    Unsigned(u32),

    /// One nullable value, with the inner type as its argument.
    Optional,

    /// Strict borrowed text needs scratch for escaped input.
    BorrowedText,

    /// UTF-8 text.
    Text,

    /// Fixed-length array with its element as the sole type argument.
    Array(usize),

    /// Variable-length sequence.
    Sequence,
}

macro_rules! unsigned {
    ($($ty:ty),*) => {$(
        impl Schema for $ty {
            const NAME: &'static str = stringify!($ty);
            const KIND: Kind = Kind::Unsigned(Self::BITS);
            fn describe(_: &mut Fields<'_>) {}
        }
    )*};
}

unsigned!(u8, u16, u32, u64, u128);

impl Schema for alloc::borrow::Cow<'static, str> {
    const NAME: &'static str = "Cow";
    const KIND: Kind = Kind::Text;
    fn describe(_: &mut Fields<'_>) {}
}

impl Schema for &'static str {
    const NAME: &'static str = "str";
    const KIND: Kind = Kind::BorrowedText;
    fn describe(_: &mut Fields<'_>) {}
}

impl Schema for alloc::string::String {
    const NAME: &'static str = "String";
    const KIND: Kind = Kind::Text;
    fn describe(_: &mut Fields<'_>) {}
}

impl<T: Schema> Schema for Option<T> {
    const NAME: &'static str = "Option";
    const KIND: Kind = Kind::Optional;
    const OPTION_DEPTH: usize = T::OPTION_DEPTH + 1;
    fn declaration() -> TypeId {
        TypeId::of::<Option<()>>()
    }
    fn describe(fields: &mut Fields<'_>) {
        fields.argument::<T>();
    }
}

impl<T: Schema, const N: usize> Schema for [T; N] {
    const NAME: &'static str = "Array";
    const KIND: Kind = Kind::Array(N);
    fn declaration() -> TypeId {
        TypeId::of::<[(); N]>()
    }
    fn describe(fields: &mut Fields<'_>) {
        fields.argument::<T>();
    }
}

impl<T: Schema> Schema for Vec<T> {
    const NAME: &'static str = "Vec";
    const KIND: Kind = Kind::Sequence;
    fn declaration() -> TypeId {
        TypeId::of::<Vec<()>>()
    }
    fn describe(fields: &mut Fields<'_>) {
        fields.argument::<T>();
    }
}

/// Where an XML field appears in its parent.
#[derive(Debug, PartialEq, Eq)]
pub enum XmlLocation {
    /// Attribute on the parent element.
    Attribute,

    /// Child element named by the field.
    Child,

    /// Parent character content.
    Text,

    /// Self-named element.
    Element,

    /// Wrapper around a self-named child.
    Wrapped,

    /// Inlined content.
    Flatten,
}

/// An opt-in wire mapping. Logical-only schemas have none.
#[derive(Debug)]
#[non_exhaustive]
pub enum Representation {
    /// XML field locations in declaration order, independent of naming policy.
    Xml(&'static [(&'static str, XmlLocation)]),

    /// A temporary unsigned count preceding a stored binary sequence.
    Counted {
        /// Name of the wire-only count.
        count: &'static str,

        /// Width of the count in bits.
        bits: u32,

        /// Logical field whose read count references this temporary.
        field: &'static str,
    },

    /// Convert through the unsigned primitive described by the newtype.
    JsonUnsigned,

    /// Also accept strings through `FromStr`. Writers still emit unsigned numbers.
    JsonUnsignedFromStr,

    /// Exactly one recognized variant key selects a payload. Writers emit an object.
    JsonExternal {
        /// Rust variant names and their JSON keys in declaration order.
        tags: &'static [JsonField],

        /// Readers also accept JSON strings using the enum's `FromStr` grammar.
        from_str: bool,
    },

    /// JSON object members in writer order. Unknown keys are validated and skipped.
    Json(&'static [JsonField]),
}

/// String encoding of opaque bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonBinary {
    /// Mixed case input, lowercase output.
    Hex,

    /// Standard padded Base64.
    Base64,
}

/// JSON mapping of one logical field.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent JSON field policies.
pub struct JsonField {
    /// Rust field name in the owning type.
    pub field: &'static str,

    /// Decoded object key used in both directions.
    pub key: &'static str,

    /// Unsigned fallback for an absent key.
    pub default: Option<u128>,

    /// Explicit binary mapping instead of a numeric sequence.
    pub binary: Option<JsonBinary>,

    /// Permit short fixed arrays by filling missing elements with zeros.
    pub zero_pad: bool,

    /// Reject a missing key.
    pub required: bool,

    /// Omit the key for outer None.
    pub omit_none: bool,

    /// Interpret explicit null as the unsigned fallback.
    pub null_as_default: bool,

    /// Suppress a value equal to the declared fallback.
    pub omit_if_default: bool,

    /// A present null clears the inner option.
    pub three_state: bool,
}

/// Opaque position within one graph. Never persist this as a contract ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(usize);

/// One logical type, shared by all fields of the same Rust type.
struct Node {
    /// Compiled operations stay in the graph and never enter snapshots.
    json_parser: Option<&'static ParserExamples>,

    /// Used only during graph construction.
    identity: TypeId,

    /// Declaration shared across generic arguments.
    definition: Definition,

    /// Concrete type arguments in parameter order.
    arguments: Vec<NodeId>,

    /// Rust name for display.
    name: &'static str,

    /// Logical shape.
    kind: Kind,

    /// Declared wire formats.
    representations: &'static [Representation],

    /// Stored fields in declaration order.
    fields: Vec<Member>,
}

/// A field edge, including the metadata specific to its use.
struct Member {
    /// Declared Rust field name.
    name: &'static str,

    /// Optional stable number within the owner.
    id: Option<u32>,

    /// Optional declared unit.
    unit: Option<&'static str>,

    /// Target in the owning graph.
    target: NodeId,
}

/// An owned logical type graph. Obtain handles through [`Graph::root`].
pub struct Graph {
    /// Root first, followed by reachable types in discovery order.
    nodes: Vec<Node>,
}

impl Graph {
    fn intern<T: Schema>(&mut self) -> NodeId {
        let identity = TypeId::of::<T>();
        if let Some(index) = self.nodes.iter().position(|node| node.identity == identity) {
            return NodeId(index);
        }

        // Reserve the target before descending so a back edge can resolve it.
        let owner = NodeId(self.nodes.len());
        self.nodes.push(Node {
            json_parser: T::JSON_PARSER,
            identity,
            definition: Definition {
                identity: T::declaration(),
                owner: T::OWNER,
            },
            arguments: Vec::new(),
            name: T::NAME,
            kind: T::KIND,
            representations: T::REPRESENTATIONS,
            fields: Vec::new(),
        });
        T::describe(&mut Fields { graph: self, owner });
        owner
    }

    /// Reachable concrete uses, with each recursive node visited once.
    pub fn types(&self) -> impl ExactSizeIterator<Item = Type<'_>> {
        (0..self.nodes.len()).map(|index| Type {
            graph: self,
            id: NodeId(index),
        })
    }

    /// Inspect the type that requested this graph.
    #[must_use]
    pub fn root(&self) -> Type<'_> {
        Type {
            graph: self,
            id: NodeId(0),
        }
    }
}

/// Registers edges on the current node during [`Schema::describe`].
pub struct Fields<'a> {
    /// Graph under construction.
    graph: &'a mut Graph,

    /// Source node of each new edge.
    owner: NodeId,
}

impl Fields<'_> {
    /// Register one concrete generic argument in declaration order.
    pub fn argument<T: Schema>(&mut self) {
        let id = self.graph.intern::<T>();
        self.graph.nodes[self.owner.0].arguments.push(id);
    }

    /// Append a field. Manual implementations must keep names and IDs unique
    /// within their struct. The derive checks IDs at compile time.
    pub fn field<T: Schema>(
        &mut self,
        name: &'static str,
        id: Option<u32>,
        unit: Option<&'static str>,
    ) {
        let target = self.graph.intern::<T>();
        self.graph.nodes[self.owner.0].fields.push(Member {
            name,
            id,
            unit,
            target,
        });
    }
}

/// A declaration shared by concrete uses. Its identity is never persisted.
#[derive(Clone, Copy)]
pub struct Definition {
    /// Compiler-local declaration identity.
    identity: TypeId,

    /// Stable owner key used by publication tools.
    owner: &'static str,
}

impl Definition {
    /// Compare declarations within a schema.
    #[must_use]
    pub fn id(self) -> TypeId {
        self.identity
    }

    /// Owner of field IDs across published uses.
    #[must_use]
    pub fn owner(self) -> &'static str {
        self.owner
    }
}

/// A type handle valid for the lifetime of its graph.
#[derive(Clone, Copy)]
pub struct Type<'g> {
    /// Owner of the descriptors.
    graph: &'g Graph,

    /// Index of this type.
    id: NodeId,
}

impl<'g> Type<'g> {
    /// Declaration before substitution.
    #[must_use]
    pub fn definition(self) -> Definition {
        self.graph.nodes[self.id.0].definition
    }

    /// Concrete arguments in declaration order.
    pub fn arguments(self) -> impl ExactSizeIterator<Item = Self> {
        self.graph.nodes[self.id.0]
            .arguments
            .iter()
            .map(move |&id| Self {
                graph: self.graph,
                id,
            })
    }

    /// Follow a sequence edge without expanding recursive types.
    #[must_use]
    pub fn element(self) -> Option<Self> {
        if matches!(self.kind(), Kind::Sequence | Kind::Array(_)) {
            self.arguments().next()
        } else {
            None
        }
    }

    /// Compiled reader for this concrete type, even if it is only used inside a parent.
    #[must_use]
    pub fn json_parser(self) -> Option<&'static ParserExamples> {
        self.graph.nodes[self.id.0].json_parser
    }

    /// Graph-local identity of this type.
    #[must_use]
    pub fn id(self) -> NodeId {
        self.id
    }

    /// Unqualified name of this type.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.graph.nodes[self.id.0].name
    }

    /// Logical category of this type.
    #[must_use]
    pub fn kind(self) -> Kind {
        self.graph.nodes[self.id.0].kind
    }

    /// All fields in declaration order.
    pub fn fields(self) -> impl ExactSizeIterator<Item = Field<'g>> {
        self.graph.nodes[self.id.0]
            .fields
            .iter()
            .map(move |member| Field {
                graph: self.graph,
                member,
            })
    }

    /// Look up a Rust field by name.
    #[must_use]
    pub fn field(self, name: &str) -> Option<Field<'g>> {
        self.fields().find(|field| field.name() == name)
    }

    /// Wire mappings declared for this type.
    #[must_use]
    pub fn representations(self) -> &'g [Representation] {
        self.graph.nodes[self.id.0].representations
    }
}

/// A borrowed field descriptor. Follow [`Field::ty`] to inspect its type.
#[derive(Clone, Copy)]
pub struct Field<'g> {
    /// Owner of the descriptors.
    graph: &'g Graph,

    /// Field in its parent node.
    member: &'g Member,
}

impl<'g> Field<'g> {
    /// Rust field name.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.member.name
    }

    /// Declared field number, scoped to the enclosing struct.
    #[must_use]
    pub fn id(self) -> Option<u32> {
        self.member.id
    }

    /// Unit annotation, if supplied.
    #[must_use]
    pub fn unit(self) -> Option<&'static str> {
        self.member.unit
    }

    /// Type at the other end of this edge.
    #[must_use]
    pub fn ty(self) -> Type<'g> {
        Type {
            graph: self.graph,
            id: self.member.target,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_edge_resolves_to_root() {
        struct Link;
        impl Schema for Link {
            const NAME: &'static str = "Link";

            fn describe(fields: &mut Fields<'_>) {
                fields.field::<Self>("next", None, None);
            }
        }

        let graph = Link::schema();
        let root = graph.root();
        assert_eq!(root.field("next").unwrap().ty().id(), root.id());
        assert_eq!(graph.nodes.len(), 1);
    }

    #[test]
    fn unsigned_leaves() {
        for (graph, width) in [
            (u8::schema(), 8),
            (u16::schema(), 16),
            (u32::schema(), 32),
            (u64::schema(), 64),
            (u128::schema(), 128),
        ] {
            assert_eq!(graph.root().kind(), Kind::Unsigned(width));
            assert_eq!(graph.root().fields().len(), 0);
            assert!(graph.root().representations().is_empty());
        }
    }
}

/// Behavior for an unknown JSON variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownPolicy {
    /// Requires an explicit choice before publication.
    Undeclared,

    /// Reject all unrecognized tags.
    Closed,

    /// Save the complete original object.
    Preserve,

    /// Keep only a marker.
    Discard,
}

/// Marker for an absent adjacent-tag payload.
#[doc(hidden)]
pub struct NoPayload;
impl Schema for NoPayload {
    const NAME: &'static str = "NoPayload";
    const KIND: Kind = Kind::Unit;
    fn describe(_: &mut Fields<'_>) {}
}

impl Schema for () {
    const NAME: &'static str = "()";
    const KIND: Kind = Kind::Null;
    fn describe(_: &mut Fields<'_>) {}
}

impl JsonField {
    /// Mapping with required presence and no scalar overrides.
    #[doc(hidden)]
    #[must_use]
    pub const fn required(field: &'static str, key: &'static str) -> Self {
        Self {
            field,
            key,
            default: None,
            binary: None,
            zero_pad: false,
            required: true,
            omit_none: false,
            null_as_default: false,
            omit_if_default: false,
            three_state: false,
        }
    }
}
