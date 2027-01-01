//! Preserve format 1 bytes and normalize both formats to indexed type graphs.
use crate::Result;
#[cfg(any(test, feature = "publisher"))]
use published::{
    Descriptor,
    schema::{Kind, Representation, Type},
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

/// Format 1 always emits every key, rejects null and skips unknown keys.
#[codec(json)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Member {
    /// Logical identity.
    pub id: u32,

    /// Decoded JSON key used for reading and writing.
    pub key: String,

    /// Missing-key fallback. Null means required.
    pub default: Nullable<u128>,
}

/// Restrict publication names to single portable directory components.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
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
}

impl Node {
    pub(crate) fn scalar(unsigned: u32) -> Self {
        Self {
            owner: String::new(),
            unsigned,
            sequence: false,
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
fn mapping(ty: Type<'_>) -> Result<Vec<Member>> {
    let [Representation::Json(fields)] = ty.representations() else {
        return Err(format!("{} needs a JSON mapping", ty.name()).into());
    };
    fields
        .iter()
        .map(|m| {
            Ok(Member {
                id: ty
                    .field(m.field)
                    .and_then(published::schema::Field::id)
                    .ok_or("missing JSON field ID")?,
                key: m.key.into(),
                default: Nullable(m.default),
            })
        })
        .collect()
}

impl Snapshot {
    #[cfg(any(test, feature = "publisher"))]
    pub(crate) fn export(d: &Descriptor) -> Result<Self> {
        let root = d.graph.root();
        let legacy = !d.alias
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
                Kind::Sequence => node.sequence = true,
                Kind::Struct => {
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
                        node.json = Nullable(Some(mapping(ty)?));
                    }
                }
                _ => return Err("unsupported schema kind".into()),
            }
            nodes.push(node);
        }
        let snapshot = Self {
            format: if legacy { 1 } else { 2 },
            name: d.name.into(),
            version: d.version,
            nodes,
        };
        snapshot.validate()?;
        Ok(snapshot)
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
            if node.owner.is_empty() {
                let shape = if node.sequence {
                    node.arguments.len() == 1 && node.unsigned == 0
                } else {
                    node.arguments.is_empty() && matches!(node.unsigned, 8 | 16 | 32 | 64 | 128)
                };
                if !shape || !node.fields.is_empty() || node.json.0.is_some() {
                    return Err("invalid leaf or sequence".into());
                }
                continue;
            }
            if !valid_name(&node.owner)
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
                    let width = self.nodes[f.target as usize].unsigned;
                    if !ids.insert(m.id)
                        || !keys.insert(&m.key)
                        || m.default
                            .0
                            .is_some_and(|n| width == 0 || (width < 128 && n >= 1u128 << width))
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
