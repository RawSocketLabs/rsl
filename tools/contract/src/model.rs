//! Snapshot format 1 covers one flat definition per published root.
use crate::Result;
use published::{
    Descriptor,
    schema::{Kind, Representation},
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
pub(crate) struct Snapshot {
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

impl Snapshot {
    /// Resolve the actual compiled metadata. Never serialize graph-local indices.
    pub(crate) fn export(d: &Descriptor) -> Result<Self> {
        let root = d.graph.root();
        let mut fields = Vec::new();
        for f in root.fields() {
            let Kind::Unsigned(unsigned) = f.ty().kind() else {
                return Err("unsupported logical type".into());
            };
            fields.push(Field {
                id: f.id().ok_or("missing field ID")?,
                unsigned,
                unit: Nullable(f.unit().map(str::to_owned)),
            });
        }
        fields.sort_by_key(|f| f.id);
        let json = match d.covered {
            [] => None,
            [Representation::Json(mapping)] => {
                let mut members = Vec::new();
                for m in *mapping {
                    let id = root
                        .field(m.field)
                        .and_then(published::schema::Field::id)
                        .ok_or("unresolved JSON field")?;
                    members.push(Member {
                        id,
                        key: m.key.into(),
                        default: Nullable(m.default),
                    });
                }
                Some(members)
            }
            _ => return Err("unsupported representation".into()),
        };
        let snapshot = Self {
            format: 1,
            name: d.name.into(),
            version: d.version,
            fields,
            json: Nullable(json),
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Fail closed on unknown formats, dangling IDs and impossible mappings.
    pub(crate) fn validate(&self) -> Result<()> {
        if self.format != 1 || self.version == 0 || !valid_name(&self.name) {
            return Err("invalid name, version or snapshot format".into());
        }
        if !self.fields.windows(2).all(|p| p[0].id < p[1].id)
            || self
                .fields
                .iter()
                .any(|f| !matches!(f.unsigned, 8 | 16 | 32 | 64 | 128))
        {
            return Err("invalid unsigned width or unordered/duplicate IDs".into());
        }
        if let Some(json) = &self.json.0 {
            let mut ids = BTreeSet::new();
            let mut keys = BTreeSet::new();
            if json.len() != self.fields.len() {
                return Err("incomplete JSON mapping".into());
            }
            for m in json {
                let field = self.field(m.id).ok_or("unknown JSON field ID")?;
                if !ids.insert(m.id)
                    || !keys.insert(&m.key)
                    || m.default
                        .0
                        .is_some_and(|n| field.unsigned < 128 && n >= 1u128 << field.unsigned)
                {
                    return Err("duplicate JSON binding or out-of-range default".into());
                }
            }
        }
        Ok(())
    }

    /// Find a field by stable ID.
    pub(crate) fn field(&self, id: u32) -> Option<&Field> {
        self.fields
            .binary_search_by_key(&id, |f| f.id)
            .ok()
            .map(|i| &self.fields[i])
    }

    /// Canonical bytes include one final newline.
    pub(crate) fn bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = json::encode(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Reject unknown keys and noncanonical representations by exact re-encoding.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let s: Self = json::decode(bytes)?;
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
            data.replace("\"unsigned\":32", "\"unsigned\":30"),
            data.replace("\"default\":3", "\"default\":4294967296"),
        ] {
            assert!(Snapshot::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
