//! Directional compatibility rules, independent of Git and the filesystem.
use crate::model::Snapshot;
use std::collections::{BTreeMap, BTreeSet};
use wire::json;

/// Compare every supported writer/reader pair and reserve IDs across all history.
pub(crate) fn compare(
    history: &BTreeMap<u32, Snapshot>,
    supported: &BTreeSet<u32>,
    draft: &Snapshot,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    let mut previous = BTreeSet::new();
    for release in history.values().chain([draft]) {
        let ids: BTreeSet<_> = release.fields.iter().map(|f| f.id).collect();
        for id in ids.difference(&previous) {
            if !seen.insert(*id) {
                errors.push(format!(
                    "{} v{} field {id}: retired ID reused",
                    draft.name, release.version
                ));
            }
        }
        previous = ids;
    }
    for old in history.values().filter(|s| supported.contains(&s.version)) {
        if old.json.0.is_some() && draft.json.0.is_none() {
            errors.push(format!(
                "{} v{} -> v{}: JSON coverage removed",
                draft.name, old.version, draft.version
            ));
        }
        direction(old, draft, &mut errors);
        direction(draft, old, &mut errors);
    }
    errors
}

/// Match by ID before comparing accepted and emitted keys.
fn direction(writer: &Snapshot, reader: &Snapshot, errors: &mut Vec<String>) {
    let pair = format!(
        "{} writer v{} -> reader v{}",
        writer.name, writer.version, reader.version
    );
    let mappings = writer.json.0.as_ref().zip(reader.json.0.as_ref());
    let by_id = |s: &Snapshot| {
        s.json
            .0
            .iter()
            .flatten()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect::<BTreeMap<_, _>>()
    };
    let emitted_indices = by_id(writer);
    let reads = by_id(reader);
    if let Some((out, input)) = mappings {
        let emitted: BTreeMap<_, _> = out.iter().map(|m| (&m.key, m.id)).collect();
        for m in input {
            if emitted.get(&m.key).is_some_and(|id| *id != m.id) {
                errors.push(format!(
                    "{pair} JSON field {} ({}): key assigned to another ID",
                    m.id, m.key
                ));
            }
        }
    }
    for field in &reader.fields {
        let id = field.id;
        let json = mappings.map(|(out, input)| {
            (
                emitted_indices.get(&id).map(|i| &out[*i]),
                &input[reads[&id]],
            )
        });
        let Some(source) = writer.field(id) else {
            if let Some((_, member)) = json {
                if member.default.0.is_none() {
                    errors.push(format!(
                        "{pair} JSON field {id} ({}): required key missing",
                        member.key
                    ));
                }
            } else {
                errors.push(format!("{pair} logical field {id}: missing"));
            }
            continue;
        };
        if source.unsigned > field.unsigned {
            errors.push(format!(
                "{pair} logical field {id}: u{} exceeds u{}",
                source.unsigned, field.unsigned
            ));
        }
        if source.unit != field.unit {
            errors.push(format!("{pair} logical field {id}: unit changed"));
        }
        if let Some((Some(a), b)) = json {
            if a.key != b.key {
                errors.push(format!(
                    "{pair} JSON field {id}: wrote {:?}, expected {:?}",
                    a.key, b.key
                ));
            }
            if let (Some(old), Some(new)) = (a.default.0, b.default.0) {
                if old != new && writer.version < reader.version {
                    let witness = example(writer, id).unwrap_or_default();
                    errors.push(format!(
                        "{pair} JSON field {id} ({}): missing key changes meaning from {old} to {new}. Witness {witness}",
                        b.key
                    ));
                }
            }
        }
    }
}

/// Construct an input accepted by the old reader with the changed key absent.
fn example(snapshot: &Snapshot, omit: u32) -> Option<String> {
    let mut out = Vec::new();
    let mut members = Vec::new();
    for m in snapshot.json.0.as_ref()?.iter().filter(|m| m.id != omit) {
        json::encode_into(&m.key, &mut out).ok()?;
        members.push(format!("{}:7", std::str::from_utf8(&out).ok()?));
        out.clear();
    }
    Some(format!("{{{}}}", members.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Field, Member, Nullable};

    fn event() -> Snapshot {
        Snapshot::parse(include_bytes!("../../../contracts/Event/v1.json")).unwrap()
    }

    #[test]
    fn defaults_change_meaning_even_when_always_emitted() {
        let old = event();
        let mut next = old.clone();
        next.version = 2;
        next.json.0.as_mut().unwrap()[1].default = Nullable(Some(5));
        let errors = compare(&BTreeMap::from([(1, old)]), &BTreeSet::from([1]), &next);
        assert_eq!(
            errors,
            [
                r#"Event writer v1 -> reader v2 JSON field 2 (retries): missing key changes meaning from 3 to 5. Witness {"id":7}"#
            ]
        );
    }

    #[test]
    fn supported_releases_are_not_transitive() {
        let v1 = event();
        let mut v2 = v1.clone();
        v2.version = 2;
        v2.fields.push(Field {
            id: 3,
            unsigned: 8,
            unit: Nullable(None),
        });
        v2.json.0.as_mut().unwrap().push(Member {
            id: 3,
            key: "source".into(),
            default: Nullable(Some(0)),
        });
        let mut history = BTreeMap::from([(1, v1)]);
        assert_eq!(
            compare(&history, &BTreeSet::from([1]), &v2),
            Vec::<String>::new()
        );
        let mut v3 = v2.clone();
        v3.version = 3;
        v3.json.0.as_mut().unwrap()[2].default = Nullable(None);
        history.insert(2, v2);
        assert_eq!(
            compare(&history, &BTreeSet::from([1, 2]), &v3),
            ["Event writer v1 -> reader v3 JSON field 3 (source): required key missing"]
        );
        assert_eq!(
            compare(&history, &BTreeSet::from([2]), &v3),
            Vec::<String>::new()
        );
    }

    #[test]
    fn retired_ids_and_reverse_direction() {
        let mut next = event();
        let mut removed = next.clone();
        removed.version = 2;
        removed.fields.remove(0);
        removed.json.0.as_mut().unwrap().remove(0);
        let mut history = BTreeMap::from([(1, event())]);
        assert_eq!(
            compare(&history, &BTreeSet::from([1]), &removed),
            ["Event writer v2 -> reader v1 JSON field 1 (id): required key missing"]
        );
        history.insert(2, removed);
        next.version = 3;
        assert_eq!(
            compare(&history, &BTreeSet::new(), &next),
            ["Event v3 field 1: retired ID reused"]
        );
    }

    #[test]
    fn logical_and_wire_promises() {
        let mut next = event();
        let history = BTreeMap::from([(1, event())]);
        let supported = BTreeSet::from([1]);
        next.version = 2;
        next.fields[0].unsigned = 128;
        next.fields[1].unit = Nullable(Some("ms".into()));
        next.json.0.as_mut().unwrap()[0].key = "other".into();
        let errors = compare(&history, &supported, &next).join("\n");
        for rule in ["u128 exceeds u64", "unit changed", "wrote"] {
            assert!(errors.contains(rule));
        }
        next.json = Nullable(None);
        assert!(
            compare(&history, &supported, &next)
                .join("")
                .contains("coverage removed")
        );
    }
}
