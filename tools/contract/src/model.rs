//! Preserve format 1 bytes and normalize both formats to indexed type graphs.
use crate::Result;
#[cfg(any(test, feature = "publisher"))]
use published::{
    Descriptor,
    schema::{JsonBinary, Kind, Representation, Type, UnknownPolicy},
};
use std::collections::BTreeSet;
use wire::{codec, json};

/// Explicit JSON null. All snapshot keys must be present.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Nullable<T>(pub Option<T>);

impl<T: json::Encode> json::Encode for Nullable<T> {
    fn encode(&self, out: json::Encoder<'_>) -> std::result::Result<(), json::EncodeError> {
        if let Some(value) = &self.0 {
            value.encode(out)
        } else {
            out.null()
        }
    }
}
impl<'de, T: json::Decode<'de>> json::Decode<'de> for Nullable<T> {
    fn decode(input: json::Decoder<'de, '_>) -> std::result::Result<Self, json::DecodeError> {
        if input.starts_null() {
            input.null()?;
            Ok(Self(None))
        } else {
            T::decode(input).map(|v| Self(Some(v)))
        }
    }
}

/// The published name identifies both the contract and its sole definition.
#[codec(json)]
#[derive(Debug, Clone, PartialEq)]
struct Flat {
    /// Version of the snapshot grammar.
    pub format: u32,

    /// Persistent root identity, independent of Rust names.
    pub name: String,

    /// Publication version.
    pub version: u32,

    /// Logical fields sorted by scoped ID.
    pub fields: Vec<Field>,

    /// In writer order. Null means logical coverage only.
    pub json: Nullable<Vec<Member>>,
}

/// A logical unsigned scalar.
#[codec(json)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Field {
    /// Stable owner-local number.
    pub id: u32,

    /// Exact unsigned integer width.
    pub unsigned: u32,

    /// Declared physical unit.
    pub unit: Nullable<String>,
}

/// Additional policies only for fields outside the original scalar rules.
#[codec(json)]
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Wire flags mirror schema inspection.
pub(crate) struct Presence {
    /// Reject missing keys.
    pub required: bool,

    /// Outer None is absent on the wire.
    pub omit_none: bool,

    /// Null selects the numeric fallback.
    pub null_as_default: bool,

    /// Omit the numeric fallback when writing.
    pub omit_if_default: bool,

    /// A present null denotes Some(None).
    pub three_state: bool,
}

/// One mapped JSON key.
#[codec(json)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Member {
    /// Logical identity.
    pub id: u32,

    /// Decoded JSON key used for reading and writing.
    pub key: String,

    /// Unsigned fallback for a missing key.
    pub default: Nullable<u128>,

    /// Absent for original always-emitted non-nullable members.
    pub presence: Option<Presence>,

    /// String representation of a byte collection.
    pub binary: Option<String>,

    /// Explicit fill byte for a short array.
    pub pad: Option<u8>,
}

/// Restrict publication names to single portable directory components.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// External tags always write objects. The optional string form is input-only.
#[codec(json)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct External {
    /// The decoder also invokes `FromStr` on quoted input.
    pub from_str: bool,
}

/// A concrete use. All references index the owning snapshot, root first.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    /// Stable declaration key for records, empty for primitives and sequences.
    pub owner: String,

    /// Nonzero for scalar leaves.
    pub unsigned: u32,

    /// Sequences have exactly one argument, the element.
    pub sequence: bool,

    /// Exact element count for fixed sequences.
    pub length: Option<u64>,

    /// Unknown-tag behavior, present only on enum nodes.
    pub unknown: Option<String>,

    /// Absent for adjacent tags, non-enums and logical-only publications.
    pub external: Option<External>,

    /// Present only when an unsigned JSON scalar also accepts strings.
    pub from_str: Option<bool>,

    /// Frozen alternate inputs, omitted on graphs without parser examples.
    pub examples: Option<Vec<crate::examples::Example>>,

    /// Additional logical kinds, absent for original graph nodes.
    pub kind: Option<String>,

    /// Inclusive lower bound on a named unsigned domain.
    pub minimum: Option<u128>,

    /// Concrete generic arguments in parameter order.
    pub arguments: Vec<u32>,

    /// Field uses in ID order.
    pub fields: Vec<Edge>,

    /// Resolved mapping in wire order.
    pub json: Nullable<Vec<Member>>,
}

/// A scoped field reference.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Edge {
    /// Owner-local identity.
    pub id: u32,

    /// Index of the concrete field type.
    pub target: u32,

    /// Unit on this use.
    pub unit: Nullable<String>,
}

/// One publication graph. Graph-local compiler IDs never enter this file.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Snapshot {
    /// Original snapshot grammar.
    pub format: u32,

    /// Published root identity.
    pub name: String,

    /// Release number.
    pub version: u32,

    /// Reachable types in stable discovery order.
    pub nodes: Vec<Node>,

    /// Semantic or exact replay.
    pub forwarding: Option<String>,

    /// Guaranteed input capacity in bytes.
    pub max_bytes: Option<u64>,

    /// Borrowed strings can use caller storage.
    pub scratch: Option<bool>,
}

impl Node {
    #[cfg(any(test, feature = "publisher"))]
    fn set_domain(
        &mut self,
        ty: Type<'_>,
        bits: u32,
        minimum: Option<u128>,
        covered: bool,
    ) -> Result<()> {
        self.kind = Some("newtype".into());
        self.owner = ty.definition().owner().into();
        self.unsigned = bits;
        self.minimum = minimum;
        if covered {
            self.from_str = match ty.representations() {
                [Representation::JsonUnsigned] => None,
                [Representation::JsonUnsignedFromStr] => Some(true),
                _ => return Err(format!("{} needs an unsigned JSON conversion", self.owner).into()),
            };
            self.json = Nullable(Some(Vec::new()));
            #[cfg(feature = "publisher")]
            {
                self.examples = crate::examples::export(ty)?;
            }
        }
        Ok(())
    }

    fn valid_leaf_shape(&self) -> bool {
        if let Some(kind) = &self.kind {
            !self.sequence
                && self.unsigned == 0
                && match kind.as_str() {
                    "option" => self.arguments.len() == 1,
                    "text" | "unit" | "null" => self.arguments.is_empty(),
                    _ => false,
                }
        } else if self.sequence {
            self.arguments.len() == 1 && self.unsigned == 0
        } else {
            self.arguments.is_empty() && matches!(self.unsigned, 8 | 16 | 32 | 64 | 128)
        }
    }

    pub(crate) fn scalar(unsigned: u32) -> Self {
        Self {
            owner: String::new(),
            unsigned,
            sequence: false,
            length: None,
            unknown: None,
            external: None,
            from_str: None,
            examples: None,
            kind: None,
            minimum: None,
            arguments: vec![],
            fields: vec![],
            json: Nullable(None),
        }
    }

    pub(crate) fn field(&self, id: u32) -> Option<&Edge> {
        self.fields
            .binary_search_by_key(&id, |f| f.id)
            .ok()
            .map(|i| &self.fields[i])
    }
}

/// Intern a reference before expanding children so cycles terminate.
#[cfg(any(test, feature = "publisher"))]
fn reference<'a>(queue: &mut Vec<Type<'a>>, ty: Type<'a>) -> Result<u32> {
    let index = queue
        .iter()
        .position(|n| n.id() == ty.id())
        .unwrap_or_else(|| {
            queue.push(ty);
            queue.len() - 1
        });
    if index >= 1024 {
        return Err("schema node budget exceeded".into());
    }
    Ok(index.try_into()?)
}

#[cfg(any(test, feature = "publisher"))]
fn set_mapping(ty: Type<'_>, node: &mut Node) -> Result<()> {
    let fields = match ty.representations() {
        [Representation::Json(fields)] => fields,
        [Representation::JsonExternal { tags, from_str }] => {
            node.external = Some(External {
                from_str: *from_str,
            });
            #[cfg(feature = "publisher")]
            if *from_str {
                node.examples = crate::examples::export(ty)?;
            }
            tags
        }
        _ => return Err(format!("{} needs a JSON mapping", ty.name()).into()),
    };
    let members = fields
        .iter()
        .map(|m| {
            let field = ty.field(m.field).ok_or("unknown JSON field")?;
            Ok(Member {
                id: field.id().ok_or("missing JSON field ID")?,
                key: m.key.into(),
                default: Nullable(m.default),
                binary: m.binary.map(|b| {
                    match b {
                        JsonBinary::Hex => "hex",
                        JsonBinary::Base64 => "base64",
                    }
                    .into()
                }),
                pad: m.zero_pad.then_some(0),
                presence: (field.ty().kind() == Kind::Optional
                    || m.null_as_default
                    || m.omit_if_default)
                    .then_some(Presence {
                        required: m.required,
                        omit_none: m.omit_none,
                        null_as_default: m.null_as_default,
                        omit_if_default: m.omit_if_default,
                        three_state: m.three_state,
                    }),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    node.json = Nullable(Some(members));
    Ok(())
}

impl Snapshot {
    #[cfg(any(test, feature = "publisher"))]
    pub(crate) fn export(d: &Descriptor) -> Result<Self> {
        let root = d.graph.root();
        let legacy = d.forwarding.is_none()
            && !d.scratch
            && d.max_bytes.is_none()
            && root.kind() == Kind::Struct
            && !d.alias
            && root.definition().owner() == d.name
            && root.arguments().len() == 0
            && root
                .fields()
                .all(|f| matches!(f.ty().kind(), Kind::Unsigned(_)));
        let mut queue = vec![root];
        let mut nodes = Vec::new();
        while let Some(ty) = queue.get(nodes.len()).copied() {
            let mut node = Node::scalar(0);
            for arg in ty.arguments() {
                node.arguments.push(reference(&mut queue, arg)?);
            }
            match ty.kind() {
                Kind::Unsigned(bits) => node.unsigned = bits,
                Kind::Newtype { bits, minimum } => {
                    node.set_domain(ty, bits, minimum, !d.covered.is_empty())?;
                }
                Kind::Sequence => node.sequence = true,
                Kind::Array(n) => {
                    node.sequence = true;
                    node.length = Some(n.try_into()?);
                }
                Kind::Optional => node.kind = Some("option".into()),
                Kind::Text => node.kind = Some("text".into()),
                Kind::Null => node.kind = Some("null".into()),
                Kind::Unit => node.kind = Some("unit".into()),
                Kind::BorrowedText => {
                    if !d.covered.is_empty() && !d.scratch {
                        return Err("borrowed text requires scratch for escaped input".into());
                    }
                    node.kind = Some("text".into());
                }
                Kind::Struct | Kind::Enum(_) => {
                    if let Kind::Enum(policy) = ty.kind() {
                        node.unknown = Some(
                            match policy {
                                UnknownPolicy::Undeclared => {
                                    return Err(
                                        "published enum requires an explicit unknown policy".into(),
                                    );
                                }
                                UnknownPolicy::Closed => "closed",
                                UnknownPolicy::Preserve => "preserve",
                                UnknownPolicy::Discard => "discard",
                            }
                            .into(),
                        );
                    }
                    node.owner = if legacy {
                        d.name
                    } else {
                        ty.definition().owner()
                    }
                    .into();
                    let mut fields: Vec<_> = ty.fields().collect();
                    fields.sort_by_key(|f| f.id());
                    for f in fields {
                        node.fields.push(Edge {
                            id: f.id().ok_or_else(|| {
                                format!("{}.{} requires a stable field ID", node.owner, f.name())
                            })?,
                            target: reference(&mut queue, f.ty())?,
                            unit: Nullable(f.unit().map(str::to_owned)),
                        });
                    }
                    if !d.covered.is_empty() {
                        set_mapping(ty, &mut node)?;
                    }
                }
                _ => return Err("unsupported schema kind".into()),
            }
            nodes.push(node);
        }
        let legacy = legacy
            && nodes[0]
                .json
                .0
                .iter()
                .flatten()
                .all(|m| m.presence.is_none());
        let snapshot = Self {
            format: if legacy { 1 } else { 2 },
            name: d.name.into(),
            version: d.version,
            forwarding: d.forwarding.map(str::to_owned),
            scratch: d.scratch.then_some(true),
            max_bytes: d.max_bytes,
            nodes,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn valid_binding(&self, m: &Member, mut index: u32) -> bool {
        if m.binary.is_some() || m.pad.is_some() {
            let node = &self.nodes[index as usize];
            let Some(element) = node
                .arguments
                .first()
                .and_then(|i| self.nodes.get(*i as usize))
            else {
                return false;
            };
            if !node.sequence
                || !element.owner.is_empty()
                || element.unsigned == 0
                || m.binary.as_ref().is_some_and(|b| {
                    element.unsigned != 8 || !matches!(b.as_str(), "hex" | "base64")
                })
                || m.pad.is_some_and(|p| p != 0 || node.length.is_none())
            {
                return false;
            }
        }
        let mut depth = 0;
        let width = loop {
            let Some(node) = self.nodes.get(index as usize) else {
                return false;
            };
            if node.kind.as_deref() != Some("option") {
                if node
                    .minimum
                    .is_some_and(|min| m.default.0.is_some_and(|d| d < min))
                {
                    return false;
                }
                break node.unsigned;
            }
            let [arg] = node.arguments.as_slice() else {
                return false;
            };
            depth += 1;
            if depth > 2 {
                return false;
            }
            index = *arg;
        };
        let fallback = m.default.0;
        if fallback.is_some_and(|n| width == 0 || (width < 128 && n >= 1u128 << width)) {
            return false;
        }
        let Some(p) = &m.presence else {
            return depth == 0;
        };
        if self.format == 1
            || p.three_state != (depth == 2)
            || (p.omit_if_default && fallback.is_none())
        {
            return false;
        }
        match depth {
            0 => {
                fallback.is_some()
                    && !p.required
                    && !p.omit_none
                    && (p.null_as_default || p.omit_if_default)
            }
            1 => {
                let exclusive = [p.required, fallback.is_some(), p.omit_none];
                !p.null_as_default && exclusive.into_iter().filter(|v| *v).count() <= 1
            }
            _ => p.omit_none && !p.required && !p.null_as_default && fallback.is_none(),
        }
    }

    fn validate_policy(&self) -> Result<()> {
        if (self.forwarding.is_some() || self.scratch.is_some() || self.max_bytes.is_some())
            && (self.format != 2
                || self.nodes[0].json.0.is_none()
                || self.scratch == Some(false)
                || self.max_bytes == Some(0)
                || self
                    .forwarding
                    .as_deref()
                    .is_some_and(|v| !matches!(v, "value" | "exact")))
        {
            return Err("invalid JSON guarantees".into());
        }
        for n in &self.nodes {
            if n.from_str.is_some()
                && (n.from_str != Some(true)
                    || n.kind.as_deref() != Some("newtype")
                    || n.json.0.is_none())
            {
                return Err("string input requires a JSON scalar".into());
            }
            if n.external.is_some()
                && (self.format != 2
                    || n.json.0.is_none()
                    || n.unknown.as_deref() != Some("closed"))
            {
                return Err("external tags require a closed JSON enum".into());
            }
            if let Some(cases) = &n.examples {
                if !crate::examples::valid(n, cases) {
                    return Err("invalid JSON conversion examples".into());
                }
            }
            if let Some(policy) = n.unknown.as_deref() {
                if n.owner.is_empty()
                    || n.kind.is_some()
                    || !matches!(policy, "discard" | "preserve" | "closed")
                {
                    return Err("invalid variant policy".into());
                }
                if self.forwarding.is_some() && policy == "discard" {
                    return Err("discard cannot guarantee forwarding".into());
                }
            }
        }
        Ok(())
    }

    /// Validate every index before compatibility traversal.
    pub(crate) fn validate(&self) -> Result<()> {
        if !matches!(self.format, 1 | 2)
            || self.version == 0
            || !valid_name(&self.name)
            || self.nodes.len() > 1024
            || self.nodes.first().is_none_or(|n| n.owner.is_empty())
        {
            return Err("invalid publication root".into());
        }
        self.validate_policy()?;
        let mut reached = BTreeSet::from([0]);
        for (index, node) in self.nodes.iter().enumerate() {
            if !reached.contains(&index) {
                return Err("unreachable snapshot node".into());
            }
            for target in node
                .arguments
                .iter()
                .chain(node.fields.iter().map(|f| &f.target))
            {
                if *target as usize >= self.nodes.len() {
                    return Err("dangling type reference".into());
                }
                reached.insert(*target as usize);
            }
            if node.length.is_some() && !node.sequence {
                return Err("length requires a sequence".into());
            }
            if node.kind.as_deref() == Some("newtype") {
                if self.format != 2
                    || !valid_name(&node.owner)
                    || node.sequence
                    || !node.arguments.is_empty()
                    || !node.fields.is_empty()
                    || !matches!(node.unsigned, 8 | 16 | 32 | 64 | 128)
                    || node
                        .minimum
                        .is_some_and(|m| node.unsigned < 128 && m >= 1u128 << node.unsigned)
                    || node.json.0.is_some() != self.nodes[0].json.0.is_some()
                    || node.json.0.as_ref().is_some_and(|v| !v.is_empty())
                {
                    return Err("invalid unsigned newtype".into());
                }
                continue;
            }
            if node.minimum.is_some() {
                return Err("unexpected minimum".into());
            }
            if node.owner.is_empty() {
                if node.sequence && self.nodes[0].json.0.is_some() {
                    let element = node.arguments.first().map(|i| &self.nodes[*i as usize]);
                    if let Some(option) = element.filter(|n| n.kind.as_deref() == Some("option")) {
                        let inner = option
                            .arguments
                            .first()
                            .and_then(|i| self.nodes.get(*i as usize));
                        if inner.is_some_and(|n| n.kind.as_deref() == Some("option")) {
                            return Err("nested options require a three_state object field".into());
                        }
                    }
                }
                if !node.valid_leaf_shape() || !node.fields.is_empty() || node.json.0.is_some() {
                    return Err("invalid leaf or sequence".into());
                }
                continue;
            }
            if node.kind.is_some()
                || !valid_name(&node.owner)
                || node.sequence
                || node.unsigned != 0
                || !node.fields.windows(2).all(|p| p[0].id < p[1].id)
                || node.json.0.is_some() != self.nodes[0].json.0.is_some()
            {
                return Err("invalid record or incomplete mapping".into());
            }
            if let Some(json) = &node.json.0 {
                let mut ids = BTreeSet::new();
                let mut keys = BTreeSet::new();
                if json.len() != node.fields.len() {
                    return Err("incomplete JSON mapping".into());
                }
                for m in json {
                    let f = node.field(m.id).ok_or("unknown JSON field ID")?;
                    if !ids.insert(m.id) || !keys.insert(&m.key) || !self.valid_binding(m, f.target)
                    {
                        return Err("invalid JSON binding".into());
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = if self.format == 1 {
            let root = &self.nodes[0];
            let fields = root
                .fields
                .iter()
                .map(|f| Field {
                    id: f.id,
                    unit: f.unit.clone(),
                    unsigned: self.nodes[f.target as usize].unsigned,
                })
                .collect();
            json::encode(&Flat {
                format: 1,
                name: self.name.clone(),
                version: self.version,
                fields,
                json: root.json.clone(),
            })?
        } else {
            json::encode(self)?
        };
        bytes.push(b'\n');
        Ok(bytes)
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let s = if bytes.starts_with(br#"{"format":1,"#) {
            let old: Flat = json::decode(bytes)?;
            let mut root = Node::scalar(0);
            root.owner.clone_from(&old.name);
            root.json = old.json;
            let mut nodes = vec![root];
            for f in old.fields {
                if !matches!(f.unsigned, 8 | 16 | 32 | 64 | 128) {
                    return Err("invalid legacy integer width".into());
                }
                let target = nodes
                    .iter()
                    .position(|n| n.unsigned == f.unsigned)
                    .unwrap_or_else(|| {
                        nodes.push(Node::scalar(f.unsigned));
                        nodes.len() - 1
                    })
                    .try_into()?;
                nodes[0].fields.push(Edge {
                    id: f.id,
                    target,
                    unit: f.unit,
                });
            }
            Self {
                format: 1,
                name: old.name,
                version: old.version,
                forwarding: None,
                scratch: None,
                max_bytes: None,
                nodes,
            }
        } else {
            json::decode(bytes)?
        };
        s.validate()?;
        if s.bytes()? != bytes {
            return Err("noncanonical or unsupported snapshot".into());
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use published::contract;

    /// A Rust rename with exactly the v1 wire keys and logical IDs.
    #[contract(version = 1, name = "Event")]
    #[codec(json)]
    struct Renamed {
        /// Different local spelling.
        #[field(id = 1)]
        #[json(name = "id")]
        identifier: u64,

        /// Original missing-key rule.
        #[field(id = 2)]
        #[json(default = 3)]
        retries: u32,
    }

    #[test]
    fn rust_rename_preserves_snapshot_and_wire() {
        let renamed = Snapshot::export(&RenamedContract::descriptor()).unwrap();
        assert_eq!(
            renamed.bytes().unwrap(),
            include_bytes!("../../../contracts/Event/v1.json")
        );
        let event = json::decode::<Renamed>(br#"{"id":7}"#).unwrap();
        assert_eq!(json::encode(&event).unwrap(), br#"{"id":7,"retries":3}"#);
    }

    #[test]
    fn snapshot_reader_is_strict() {
        let event = Snapshot::export(&RenamedContract::descriptor()).unwrap();
        let data = String::from_utf8(event.bytes().unwrap()).unwrap();
        for bad in [
            data.replace("\"format\":1", "\"format\":2"),
            data.replace("\"format\":1", "\"format\":1,\"unknown\":0"),
            data.replace("\"id\":2", "\"id\":1"),
            data.replace("\"unsigned\":32", "\"unsigned\":0"),
            data.replace("\"unsigned\":32", "\"unsigned\":30"),
            data.replace("\"default\":3", "\"default\":4294967296"),
        ] {
            assert!(Snapshot::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
