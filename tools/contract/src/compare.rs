//! Directional compatibility rules, independent of Git and the filesystem.
use crate::model::{Member, Node, Snapshot};
use std::collections::{BTreeMap, BTreeSet};
use wire::json;

/// Compare every supported writer/reader pair and reserve IDs across all history.
#[cfg(test)]
fn compare(
    history: &BTreeMap<u32, Snapshot>,
    supported: &BTreeSet<u32>,
    draft: &Snapshot,
) -> Vec<String> {
    check(history, supported, draft, &mut Vec::new())
}

pub(crate) fn check(
    history: &BTreeMap<u32, Snapshot>,
    supported: &BTreeSet<u32>,
    draft: &Snapshot,
    notices: &mut Vec<String>,
) -> Vec<String> {
    let mut errors = crate::examples::replay(draft, draft);
    for node in &draft.nodes {
        if node.kind.as_deref() == Some("newtype") && node.json.0.is_some() {
            let count = node
                .examples
                .iter()
                .flatten()
                .filter(|case| case.string.is_none())
                .count();
            notices.push(format!(
                "{}: TryFrom {count} examples checked, remaining conversion behavior unverified",
                crate::examples::label(draft, &node.owner)
            ));
        }
        if node.external.is_some_and(|layout| layout.from_str) || node.from_str.is_some() {
            let count = node
                .examples
                .iter()
                .flatten()
                .filter(|case| node.external.is_some() || case.string.is_some())
                .count();
            let coverage = if count == 0 {
                "grammar and meaning unverified".to_owned()
            } else {
                format!("{count} examples checked, remaining grammar and meaning unverified")
            };
            notices.push(format!(
                "{}: FromStr {coverage}",
                crate::examples::label(draft, &node.owner)
            ));
        }
    }
    let mut seen = BTreeSet::new();
    let mut previous = BTreeSet::new();
    for release in history.values().chain([draft]).filter(|s| s.format == 1) {
        let ids: BTreeSet<_> = release.nodes[0].fields.iter().map(|f| f.id).collect();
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
        if old != draft {
            errors.extend(crate::examples::replay(old, draft));
        }
        if old.nodes[0].json.0.is_some() && draft.nodes[0].json.0.is_none() {
            errors.push(format!(
                "{} v{} -> v{}: JSON coverage removed",
                draft.name, old.version, draft.version
            ));
        }
        if old.forwarding.is_some()
            && (draft.forwarding.is_none()
                || old.forwarding.as_deref() == Some("exact") && old.forwarding != draft.forwarding)
        {
            errors.push(format!(
                "{} v{}: forwarding guarantee weakened",
                draft.name, old.version
            ));
        }
        if old.max_bytes > draft.max_bytes {
            errors.push(format!(
                "{} v{}: guaranteed byte capacity reduced",
                draft.name, old.version
            ));
        }
        direction(old, draft, &mut errors, notices);
        direction(draft, old, &mut errors, notices);
    }
    errors
}

fn indices(node: &Node) -> BTreeMap<u32, usize> {
    node.json
        .0
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, m)| (m.id, i))
        .collect()
}

fn check_keys(
    out: &[crate::model::Member],
    input: &[crate::model::Member],
    pair: &str,
    errors: &mut Vec<String>,
) {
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

impl Member {
    fn required(&self) -> bool {
        self.presence
            .as_ref()
            .map_or(self.default.0.is_none(), |p| p.required)
    }

    fn may_omit(&self) -> bool {
        self.presence
            .as_ref()
            .is_some_and(|p| p.omit_none || p.omit_if_default)
    }
}

/// Compare emitted omissions in each direction and shared input meanings once.
fn check_presence(
    a: &Member,
    b: &Member,
    pair: &str,
    older: bool,
    flat: Option<&Node>,
    errors: &mut Vec<String>,
) {
    let id = a.id;
    if a.may_omit() && b.required() {
        errors.push(format!(
            "{pair} JSON field {id} ({}): writer may omit required key",
            b.key
        ));
    }
    if !older {
        return;
    }
    if !a.required() && !b.required() && a.default != b.default {
        let meaning = |v: Option<u128>| v.map_or_else(|| "None".to_owned(), |n| n.to_string());
        let old = meaning(a.default.0);
        let new = meaning(b.default.0);
        let witness = flat
            .and_then(|node| example(node, id))
            .map_or_else(String::new, |v| format!(". Witness {v}"));
        errors.push(format!(
            "{pair} JSON field {id} ({}): missing key changes meaning from {old} to {new}{witness}",
            b.key
        ));
    }
    if a.presence.as_ref().is_some_and(|p| p.three_state)
        != b.presence.as_ref().is_some_and(|p| p.three_state)
    {
        errors.push(format!(
            "{pair} JSON field {id} ({}): null changes meaning",
            b.key
        ));
    }
}

/// Compare numeric ranges and fixed lengths for this use of a type.
fn compare_values(
    writer: &Node,
    reader: &Node,
    padded: bool,
    pair: &str,
    errors: &mut Vec<String>,
) {
    let emitted = writer.minimum.unwrap_or(0);
    let accepted = reader.minimum.unwrap_or(0);
    if emitted < accepted {
        errors.push(format!(
            "{pair} {}: writer minimum {emitted} below reader minimum {accepted}",
            writer.owner
        ));
    }
    if writer.unsigned > reader.unsigned {
        errors.push(format!(
            "{pair}: u{} exceeds u{}",
            writer.unsigned, reader.unsigned
        ));
    }
    if writer.length != reader.length
        && !matches!((writer.length,reader.length),(Some(a),Some(b)) if padded && a<b)
    {
        errors.push(format!("{pair}: incompatible array length"));
    }
}

/// Compare writer layouts in both directions, accepted input forms only from old to new.
fn check_layout(writer: &Node, reader: &Node, older: bool, pair: &str, errors: &mut Vec<String>) {
    if older && writer.from_str.is_some() && reader.from_str.is_none() {
        errors.push(format!("{pair}: reader removed JSON string input"));
    }
    match (writer.external, reader.external) {
        (Some(_), None) | (None, Some(_)) => errors.push(format!(
            "{pair}: JSON enum layout changed between adjacent and external tags"
        )),
        (Some(old), Some(new)) if older && old.from_str && !new.from_str => {
            errors.push(format!("{pair}: reader removed JSON string input"));
        }
        _ => {}
    }
}

fn check_variants(
    writer: &Node,
    reader: &Node,
    pair: &str,
    errors: &mut Vec<String>,
    notices: &mut Vec<String>,
) {
    let Some(policy) = reader.unknown.as_deref() else {
        return;
    };
    for v in &writer.fields {
        if reader.field(v.id).is_none() {
            match policy {
                "discard" => notices.push(format!("{pair}: discards unknown variant {}", v.id)),
                "preserve" => {}
                _ => errors.push(format!("{pair}: closed enum rejects variant {}", v.id)),
            }
        }
    }
}

/// Match by ID before comparing accepted and emitted keys.
fn direction(
    writer: &Snapshot,
    reader: &Snapshot,
    errors: &mut Vec<String>,
    notices: &mut Vec<String>,
) {
    let pair = format!(
        "{} writer v{} -> reader v{}",
        writer.name, writer.version, reader.version
    );
    let older = writer.version < reader.version;
    let flat = writer.format == 1;
    let mut queue = std::collections::VecDeque::from([(0u32, 0u32, String::new(), false)]);
    let mut visited = BTreeSet::new();
    let mut remaining = 100_000usize;
    while let Some((w, r, path, padded)) = queue.pop_front() {
        if !visited.insert((w, r, padded)) {
            continue;
        }
        let writer = &writer.nodes[w as usize];
        let reader = &reader.nodes[r as usize];
        let Some(left) = remaining.checked_sub(reader.fields.len() + writer.fields.len() + 1)
        else {
            errors.push(format!("{pair}: comparison budget exhausted"));
            return;
        };
        remaining = left;
        let pair = format!("{pair}{path}");
        if writer.owner != reader.owner
            || writer.kind != reader.kind
            || writer.unknown.is_some() != reader.unknown.is_some()
            || writer.sequence != reader.sequence
            || (writer.unsigned == 0) != (reader.unsigned == 0)
        {
            errors.push(format!("{pair}: incompatible logical types"));
            continue;
        }
        compare_values(writer, reader, padded, &pair, errors);
        if writer.sequence || writer.kind.as_deref() == Some("option") {
            queue.push_back((
                writer.arguments[0],
                reader.arguments[0],
                format!("{path}[]"),
                false,
            ));
        }
        let mappings = writer.json.0.as_ref().zip(reader.json.0.as_ref());
        let emitted_indices = indices(writer);
        let reads = indices(reader);
        if let Some((out, input)) = mappings {
            check_layout(writer, reader, older, &pair, errors);
            check_keys(out, input, &pair, errors);
        }
        check_variants(writer, reader, &pair, errors, notices);
        for field in &reader.fields {
            let id = field.id;
            let json = mappings.map(|(out, input)| {
                (
                    emitted_indices.get(&id).map(|i| &out[*i]),
                    &input[reads[&id]],
                )
            });
            let Some(source) = writer.field(id) else {
                if reader.unknown.is_some() {
                    continue;
                }
                if let Some((_, member)) = json {
                    if member.required() {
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
            let pad = json.is_some_and(|(_, b)| b.pad.is_some());
            queue.push_back((source.target, field.target, format!("{path}.{id}"), pad));
            if source.unit != field.unit {
                errors.push(format!("{pair} logical field {id}: unit changed"));
            }
            if let Some((Some(a), b)) = json {
                if a.binary != b.binary {
                    errors.push(format!(
                        "{pair} JSON field {id} ({}): byte encoding changed",
                        b.key
                    ));
                }
                if a.key != b.key {
                    errors.push(format!(
                        "{pair} JSON field {id}: wrote {:?}, expected {:?}",
                        a.key, b.key
                    ));
                }
                check_presence(a, b, &pair, older, flat.then_some(writer), errors);
            }
        }
    }
}

/// Construct an input accepted by the old reader with the changed key absent.
fn example(snapshot: &Node, omit: u32) -> Option<String> {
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
    use crate::model::{Edge, Nullable};

    fn event() -> Snapshot {
        Snapshot::parse(include_bytes!("../../../contracts/Event/v1.json")).unwrap()
    }

    #[test]
    fn defaults_change_meaning_even_when_always_emitted() {
        let old = event();
        let mut next = old.clone();
        next.version = 2;
        next.nodes[0].json.0.as_mut().unwrap()[1].default = Nullable(Some(5));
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
        v2.nodes.push(Node::scalar(8));
        v2.nodes[0].fields.push(Edge {
            id: 3,
            target: 3,
            unit: Nullable(None),
        });
        v2.nodes[0].json.0.as_mut().unwrap().push(Member {
            id: 3,
            key: "source".into(),
            default: Nullable(Some(0)),
            presence: None,
            binary: None,
            pad: None,
        });
        let mut history = BTreeMap::from([(1, v1)]);
        assert_eq!(
            compare(&history, &BTreeSet::from([1]), &v2),
            Vec::<String>::new()
        );
        let mut v3 = v2.clone();
        v3.version = 3;
        v3.nodes[0].json.0.as_mut().unwrap()[2].default = Nullable(None);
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
        removed.nodes[0].fields.remove(0);
        removed.nodes[0].json.0.as_mut().unwrap().remove(0);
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
        next.nodes[1].unsigned = 128;
        next.nodes[0].fields[1].unit = Nullable(Some("ms".into()));
        next.nodes[0].json.0.as_mut().unwrap()[0].key = "other".into();
        let errors = compare(&history, &supported, &next).join("\n");
        for rule in ["u128 exceeds u64", "unit changed", "wrote"] {
            assert!(errors.contains(rule));
        }
        next.nodes[0].json = Nullable(None);
        assert!(
            compare(&history, &supported, &next)
                .join("")
                .contains("coverage removed")
        );
    }
}

#[cfg(test)]
mod graph_tests {
    use super::*;

    #[test]
    fn wider_shared_source_breaks_each_old_reader() {
        for bytes in [
            include_bytes!("../../../contracts/BatchEvent/v2.json").as_slice(),
            include_bytes!("../../../contracts/AlertEvent/v1.json").as_slice(),
            include_bytes!("../../../contracts/ArchivedBatch/v1.json").as_slice(),
        ] {
            let old = Snapshot::parse(bytes).unwrap();
            let mut draft = old.clone();
            draft.version += 1;
            let source = draft.nodes.iter().find(|n| n.owner == "Source").unwrap();
            let index = source.field(1).unwrap().target as usize;
            draft.nodes[index].unsigned = 64;
            let v = old.version;
            let errors = compare(&BTreeMap::from([(v, old)]), &BTreeSet::from([v]), &draft);
            assert_eq!(
                errors,
                [format!(
                    "{} writer v{} -> reader v{v}.1.1: u64 exceeds u32",
                    draft.name, draft.version
                )]
            );
        }
    }

    #[test]
    fn sibling_after_back_edge_is_still_checked() {
        let old = Snapshot::parse(include_bytes!("../../../contracts/BatchEvent/v2.json")).unwrap();
        let mut draft = old.clone();
        draft.version += 1;
        let batch = draft.nodes.iter_mut().find(|n| n.owner == "Batch").unwrap();
        let mut extra = batch.fields[1].clone();
        extra.id = 3;
        batch.fields.push(extra);
        batch.json.0.as_mut().unwrap().push(crate::model::Member {
            id: 3,
            key: "required".into(),
            default: crate::model::Nullable(None),
            presence: None,
            binary: None,
            pad: None,
        });
        draft.validate().unwrap();
        let errors = compare(&BTreeMap::from([(2, old)]), &BTreeSet::from([2]), &draft);
        assert_eq!(
            errors,
            ["BatchEvent writer v2 -> reader v3.2 JSON field 3 (required): required key missing"]
        );
    }

    fn update() -> Snapshot {
        Snapshot::parse(include_bytes!("../../../contracts/Update/v1.json")).unwrap()
    }

    #[test]
    fn presence_compatibility_is_directional() {
        let old = update();
        let mut new = old.clone();
        new.version = 2;
        let members = new.nodes[0].json.0.as_mut().unwrap();
        let name = members[0].presence.as_mut().unwrap();
        name.required = true;
        name.omit_none = false;
        let source = members[3].presence.as_mut().unwrap();
        source.required = false;
        source.omit_none = true;
        new.validate().unwrap();
        let errors = compare(&BTreeMap::from([(1, old)]), &BTreeSet::from([1]), &new);
        assert_eq!(
            errors,
            [
                "Update writer v1 -> reader v2 JSON field 1 (name): writer may omit required key",
                "Update writer v2 -> reader v1 JSON field 4 (source): writer may omit required key",
            ]
        );
    }

    #[test]
    fn missing_and_null_have_independent_meanings() {
        let old = update();
        let mut new = old.clone();
        new.version = 2;
        new.nodes[2].arguments = new.nodes[3].arguments.clone();
        let root = &mut new.nodes[0];
        let members = root.json.0.as_mut().unwrap();
        members[1].presence.as_mut().unwrap().three_state = false;
        members[2].default = crate::model::Nullable(None);
        members[2].presence.as_mut().unwrap().omit_if_default = false;
        new.validate().unwrap();
        let errors = compare(&BTreeMap::from([(1, old)]), &BTreeSet::from([1]), &new);
        assert!(errors.iter().any(|e| e.contains("null changes meaning")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("missing key changes meaning from 3 to None"))
        );
    }

    #[test]
    fn invalid_snapshot_presence_is_rejected() {
        let mut old = update();
        old.nodes[0].json.0.as_mut().unwrap()[2]
            .presence
            .as_mut()
            .unwrap()
            .omit_none = true;
        assert!(old.validate().is_err());
        let mut old = update();
        old.nodes[0].json.0.as_mut().unwrap()[1].presence = None;
        assert!(old.validate().is_err());
    }

    #[test]
    fn nested_options_need_an_object_key() {
        let mut graph = update();
        let mut sequence = Node::scalar(0);
        sequence.sequence = true;
        sequence.arguments.push(2);
        let target = u32::try_from(graph.nodes.len()).unwrap();
        graph.nodes.push(sequence);
        graph.nodes[0].fields.push(crate::model::Edge {
            id: 6,
            target,
            unit: crate::model::Nullable(None),
        });
        graph.nodes[0].json.0.as_mut().unwrap().push(Member {
            id: 6,
            key: "extra".into(),
            default: crate::model::Nullable(None),
            presence: None,
            binary: None,
            pad: None,
        });
        assert!(
            graph
                .validate()
                .unwrap_err()
                .to_string()
                .contains("three_state")
        );
        graph.nodes[0].json.0 = None;
        graph.validate().unwrap();
    }

    #[test]
    fn bounds_constrain_writers_and_readers() {
        let old = Snapshot::parse(include_bytes!("../../../contracts/UserId/v1.json")).unwrap();
        let mut new = old.clone();
        let history = BTreeMap::from([(1, old)]);
        let supported = BTreeSet::from([1]);
        new.version = 2;
        for (min, direction) in [
            (10, "writer v1 -> reader v2"),
            (0, "writer v2 -> reader v1"),
        ] {
            new.nodes[0].minimum = Some(min);
            new.validate().unwrap();
            let errors = compare(&history, &supported, &new);
            assert_eq!(errors.len(), 1);
            assert!(errors[0].contains(direction) && errors[0].contains("minimum"));
        }
        new.nodes[0].minimum = Some(1u128 << 64);
        assert!(new.validate().is_err());
        let mut graph = update();
        graph.nodes[6] = history[&1].nodes[0].clone();
        graph.validate().unwrap();
        graph.nodes[6].minimum = Some(4);
        assert!(graph.validate().is_err());
    }

    fn payload() -> Snapshot {
        Snapshot::parse(include_bytes!("../../../contracts/Payload/v1.json")).unwrap()
    }

    #[test]
    fn shared_array_edges_have_independent_policies() {
        let history = BTreeMap::from([(1, payload())]);
        let mut next = payload();
        next.version = 2;
        next.nodes[0].json.0.as_mut().unwrap()[2].binary = Some("hex".into());
        next.validate().unwrap();
        let errors = compare(&history, &BTreeSet::from([1]), &next);
        assert_eq!(errors.len(), 2);
        assert!(
            errors
                .iter()
                .all(|e| e.contains("mask") && e.contains("encoding"))
        );
        let mut next = payload();
        next.version = 2;
        next.nodes[2].length = Some(5);
        next.validate().unwrap();
        let errors = compare(&history, &BTreeSet::from([1]), &next);
        assert_eq!(errors.len(), 3);
        assert!(errors.iter().all(|e| e.contains("length")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("writer v2 -> reader v1.3"))
        );
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("writer v1 -> reader v2.3"))
        );
    }

    #[test]
    fn invalid_collection_snapshots_are_rejected() {
        let mut graph = payload();
        graph.nodes[0].json.0.as_mut().unwrap()[0].pad = Some(0);
        assert!(graph.validate().is_err());
        let mut graph = payload();
        graph.nodes[0].json.0.as_mut().unwrap()[3].binary = Some("hex".into());
        assert!(graph.validate().is_err());
        let mut graph = payload();
        graph.nodes[0].json.0.as_mut().unwrap()[1].binary = Some("unknown".into());
        assert!(graph.validate().is_err());
    }

    fn status() -> Snapshot {
        Snapshot::parse(include_bytes!("../../../contracts/Status/v1.json")).unwrap()
    }

    #[test]
    fn unknown_tags_and_publication_guarantees() {
        let mut old = status();
        let mut next = old.clone();
        next.version = 2;
        next.nodes[0].fields.push(crate::model::Edge {
            id: 4,
            target: 2,
            unit: crate::model::Nullable(None),
        });
        let members = next.nodes[0].json.0.as_mut().unwrap();
        let mut paused = members[1].clone();
        paused.id = 4;
        paused.key = "Paused".into();
        members.push(paused);
        next.validate().unwrap();
        let supported = BTreeSet::from([1]);
        let compare_old =
            |old: Snapshot, next: &Snapshot| compare(&BTreeMap::from([(1, old)]), &supported, next);
        assert_eq!(compare_old(old.clone(), &next), Vec::<String>::new());
        let mut reduced = next.clone();
        reduced.max_bytes = Some(4096);
        reduced.forwarding = Some("value".into());
        assert_eq!(compare_old(old.clone(), &reduced).len(), 2);
        old.nodes[0].unknown = Some("closed".into());
        assert!(compare_old(old.clone(), &next)[0].contains("closed"));
        old.nodes[0].unknown = Some("discard".into());
        assert!(old.validate().is_err());
        old.forwarding = None;
        old.validate().unwrap();
        let mut notices = Vec::new();
        assert_eq!(
            check(&BTreeMap::from([(1, old)]), &supported, &next, &mut notices),
            Vec::<String>::new()
        );
        assert!(notices[0].contains("discards unknown variant 4"));
    }
}

#[cfg(test)]
mod external_tests {
    use super::*;
    use crate::model::External;
    use published::contract;
    use wire::codec;

    /// A published object key and its alternate input grammar.
    #[contract(version = 1, closed)]
    #[codec(json, external, from_str)]
    enum Choice {
        /// The nullable payload does not make the tag optional.
        #[variant(id = 2, tag = "count")]
        Count(Option<u32>),
    }

    impl core::str::FromStr for Choice {
        type Err = core::num::ParseIntError;

        fn from_str(input: &str) -> Result<Self, Self::Err> {
            input.parse().map(|count| Self::Count(Some(count)))
        }
    }

    /// Exercise the same layout below a record boundary.
    #[contract(version = 1)]
    #[codec(json)]
    struct Envelope {
        /// Nested published enum.
        #[field(id = 7)]
        choice: Choice,
    }

    #[test]
    fn snapshots_preserve_external_metadata_only_when_covered() {
        let mut descriptor = ChoiceContract::descriptor();
        let snapshot = Snapshot::export(&descriptor).unwrap();
        let root = &snapshot.nodes[0];
        assert_eq!(root.external, Some(External { from_str: true }));
        assert_eq!(root.json.0.as_ref().unwrap()[0].key, "count");
        assert_eq!(
            Snapshot::parse(&snapshot.bytes().unwrap()).unwrap(),
            snapshot
        );
        descriptor.covered = &[];
        let mut logical = Snapshot::export(&descriptor).unwrap();
        assert_eq!(logical.nodes[0].external, None);
        logical.nodes[0].external = root.external;
        assert!(logical.validate().is_err());
        let mut invalid = snapshot.clone();
        invalid.nodes[0].unknown = Some("preserve".into());
        assert!(invalid.validate().is_err());
        let mut record = Snapshot::export(&EnvelopeContract::descriptor()).unwrap();
        record.nodes[0].external = root.external;
        assert!(record.validate().is_err());
    }

    #[test]
    fn compare_external_layout_and_reader_only_inputs() {
        let mut old = Snapshot::export(&EnvelopeContract::descriptor()).unwrap();
        old.nodes[1].external = Some(External { from_str: false });
        let old = Snapshot::parse(&old.bytes().unwrap()).unwrap();
        let mut next = Snapshot::export(&EnvelopeContract::descriptor()).unwrap();
        next.version = 2;
        let mut history = BTreeMap::from([(1, old.clone())]);
        let mut notices = Vec::new();
        assert_eq!(
            check(&history, &BTreeSet::from([1]), &next, &mut notices),
            Vec::<String>::new()
        );
        assert!(
            notices
                .iter()
                .any(|n| n.contains("Choice: FromStr grammar"))
        );
        history.insert(2, next);
        let mut draft = old;
        draft.version = 3;
        let both = BTreeSet::from([1, 2]);
        let errors = check(&history, &both, &draft, &mut Vec::new());
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("reader v3.7: reader removed JSON string input"));
        assert_eq!(
            check(&history, &BTreeSet::from([1]), &draft, &mut Vec::new()),
            Vec::<String>::new()
        );
        draft.nodes[1].external = None;
        let errors = check(&history, &both, &draft, &mut Vec::new());
        assert_eq!(errors.len(), 4);
        assert!(errors.iter().all(|e| e.contains("layout changed")));
    }
}
