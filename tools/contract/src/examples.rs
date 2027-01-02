//! Freeze independent typed expectations and exercise the compiled JSON reader.
use crate::model::{Node, Nullable, Snapshot};
use wire::codec;
#[cfg(feature = "publisher")]
use {crate::Result, published::schema::Type};

/// A string or integer input and its expected meaning, output or rejection.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Example {
    /// Decoded string contents or a complete unsigned JSON number.
    pub input: String,

    /// Only alternate scalar strings need a marker. Legacy input kinds are implicit.
    pub string: Option<bool>,

    /// True only for byte-exact writer checks. Omitted for original cases.
    pub canonical: Option<bool>,

    /// Encoded typed value, literal canonical output, or null for rejection.
    pub expected: Nullable<String>,
}

/// Primary reader. Mixed scalars also dispatch marked cases to `FromStr`.
fn reader(node: &Node) -> Option<&'static str> {
    node.json.0.as_ref()?;
    if node.kind.as_deref() == Some("newtype") {
        Some("TryFrom")
    } else if node.external.is_some_and(|e| e.from_str) {
        Some("FromStr")
    } else {
        None
    }
}

/// Each input can promise both a value and exact output. Rejection precludes either.
pub(crate) fn valid(node: &Node, cases: &[Example]) -> bool {
    if reader(node).is_none() || cases.is_empty() {
        return false;
    }
    let scalar = node.kind.as_deref() == Some("newtype");
    let integer = |text: &str, minimum: u128| {
        wire::json::decode::<u128>(text.as_bytes())
            .is_ok_and(|n| n >= minimum && (node.unsigned >= 128 || n < 1u128 << node.unsigned))
    };
    let mut semantic = std::collections::BTreeSet::new();
    let mut exact = std::collections::BTreeSet::new();
    cases.iter().all(|case| {
        if let Some(marker) = case.string {
            if !marker || node.from_str != Some(true) {
                return false;
            }
        } else if scalar && !integer(&case.input, 0) {
            return false;
        }
        if let Some(value) = &case.expected.0 {
            if scalar && !integer(value, node.minimum.unwrap_or(0))
                || !scalar && !value.starts_with('{')
            {
                return false;
            }
        }
        let key = (case.string, &case.input);
        match (case.canonical, case.expected.0.is_some()) {
            (None, false) => semantic.insert(key) && exact.insert(key),
            (None, true) => semantic.insert(key),
            (Some(true), true) => exact.insert(key),
            _ => false,
        }
    })
}

/// Freeze only the concrete reader reached through this publication's graph.
#[cfg(feature = "publisher")]
pub(crate) fn export(ty: Type<'_>) -> Result<Option<Vec<Example>>> {
    use published::Example::{Accept, Canonical, Reject};

    let Some(suite) = ty.json_parser() else {
        return Ok(None);
    };
    if ty.arguments().len() != 0 {
        return Err("parser examples require the registered concrete declaration".into());
    }
    let cases = (suite.freeze)()?;
    Ok((!cases.is_empty()).then(|| {
        cases
            .into_iter()
            .map(|case| {
                let (input, expected, canonical) = match case {
                    Accept(input, value) => (input, Some(value), None),
                    Reject(input) => (input, None, None),
                    Canonical(input, output) => (input, Some(output.into()), Some(true)),
                };
                let (input, string) = match input {
                    wire::Input::Number(text) => (text, None),
                    wire::Input::String(text) => (
                        text,
                        matches!(
                            ty.representations(),
                            [published::schema::Representation::JsonUnsignedFromStr]
                        )
                        .then_some(true),
                    ),
                };
                Example {
                    input: input.into(),
                    string,
                    expected: Nullable(expected),
                    canonical,
                }
            })
            .collect()
    }))
}

/// Identify the publication and disambiguate nested parser owners.
pub(crate) fn label(s: &Snapshot, owner: &str) -> String {
    let mut name = format!("{} v{}", s.name, s.version);
    if owner != s.name {
        name.push(' ');
        name.push_str(owner);
    }
    name
}

/// Historical examples remain obligations even if removed from current source.
pub(crate) fn replay(source: &Snapshot, draft: &Snapshot) -> Vec<String> {
    replay_in(
        source,
        draft,
        #[cfg(feature = "publisher")]
        crate::PUBLISHER.iter().find(|d| d.name == draft.name),
    )
}

/// Resolve historical owners within the current publication, never a sibling root.
fn replay_in(
    source: &Snapshot,
    draft: &Snapshot,
    #[cfg(feature = "publisher")] publication: Option<&published::Descriptor>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for node in &source.nodes {
        let Some(cases) = &node.examples else {
            continue;
        };
        let kind = reader(node);
        let label = format!(
            "{} {}",
            label(source, &node.owner),
            kind.unwrap_or("unknown")
        );
        #[cfg(feature = "publisher")]
        if let Some(suite) = publication
            .and_then(|d| {
                d.graph
                    .types()
                    .filter(|t| t.definition().owner() == node.owner)
                    .find_map(Type::json_parser)
            })
            .filter(|_| {
                draft
                    .nodes
                    .iter()
                    .any(|n| n.owner == node.owner && kind.is_some() && reader(n) == kind)
            })
        {
            for case in cases {
                let string = case.string.is_some() || kind == Some("FromStr");
                let input = if string {
                    wire::Input::String(&case.input)
                } else {
                    wire::Input::Number(&case.input)
                };
                let result = match (case.canonical, case.expected.0.as_deref()) {
                    (Some(true), Some(output)) => (suite.canonical)(input, output),
                    (None, expected) => (suite.verify)(input, expected),
                    _ => Err("invalid canonical example"),
                };
                if let Err(reason) = result {
                    let name = if case.string.is_some() {
                        format!("{} FromStr", self::label(source, &node.owner))
                    } else {
                        label.clone()
                    };
                    errors.push(format!("{name} {:?}: {reason}", case.input));
                }
            }
            continue;
        }
        #[cfg(not(feature = "publisher"))]
        let _ = (draft, cases);
        errors.push(format!("{label}: missing example reader"));
    }
    errors
}

#[cfg(all(test, feature = "publisher"))]
mod tests {
    use super::*;
    use contract_fixture::TargetContract;
    use std::collections::{BTreeMap, BTreeSet};
    use wire::{
        Input::{Number, String as Text},
        json,
    };

    /// An unpublished scalar with independent logical and output expectations.
    #[codec(via = u64, from_str, cases = IDS)]
    #[derive(Clone, Copy, published::schema::Schema, published::schema::TryFrom)]
    #[schema(min = 1)]
    struct LocalId(u64);

    impl std::str::FromStr for LocalId {
        type Err = std::num::ParseIntError;

        fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
            s.strip_prefix("id:")
                .unwrap_or_default()
                .parse::<std::num::NonZeroU64>()
                .map(|n| Self(n.get()))
        }
    }

    impl From<LocalId> for u64 {
        fn from(value: LocalId) -> Self {
            value.0
        }
    }

    const IDS: wire::Cases<LocalId> = wire::Cases::new()
        .reject(Number("0"))
        .accept_canonical(Number("7"), LocalId(7), "7")
        .reject(Text("7"))
        .accept_canonical(Text("id:7"), LocalId(7), "7");

    /// Explicit unknown policy without a publication marker.
    #[codec(json, external, from_str, cases = CHOICES)]
    #[derive(PartialEq, published::schema::Schema)]
    // The optional wrapper has the same display owner and no parser.
    #[schema(closed, owner = "Option")]
    enum LocalChoice {
        /// Whole count.
        #[variant(id = 1, tag = "count")]
        Count(u32),
    }

    impl std::str::FromStr for LocalChoice {
        type Err = std::num::ParseIntError;
        fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
            s.parse().map(Self::Count)
        }
    }

    const CHOICES: wire::Cases<LocalChoice> = wire::Cases::new()
        .accept_canonical(Text("007"), LocalChoice::Count(7), r#"{"count":7}"#)
        .reject(Text("bad"));

    /// Two fields reference one scalar, with the enum behind an optional edge.
    #[codec(json)]
    #[derive(published::schema::Schema)]
    struct Pair {
        /// First identifier.
        #[field(id = 1)]
        a: LocalId,

        /// Second identifier.
        #[field(id = 2)]
        b: LocalId,

        /// Optional choice.
        #[field(id = 3)]
        choice: Option<LocalChoice>,
    }

    #[published::contract(version = 1)]
    type First = Pair;
    #[published::contract(version = 3)]
    type Second = Pair;
    #[published::contract(version = 1, exclude(json))]
    type Logical = Pair;

    #[test]
    fn unpublished_examples_follow_each_covered_parent_once() {
        for d in [FirstContract::descriptor(), SecondContract::descriptor()] {
            let draft = Snapshot::export(&d).unwrap();
            let mut old = Snapshot::parse(&draft.bytes().unwrap()).unwrap();
            let nodes: Vec<_> = old
                .nodes
                .iter_mut()
                .filter(|n| n.examples.is_some())
                .collect();
            assert_eq!(nodes.len(), 2);
            for node in nodes {
                let cases = node.examples.as_mut().unwrap();
                assert_eq!(cases.len(), if node.owner == "LocalId" { 6 } else { 3 });
                match node.owner.as_str() {
                    "LocalId" => cases[1].expected.0 = Some("8".into()),
                    "Option" => cases[1].expected.0 = Some(r#"{"count": 7}"#.into()),
                    other => panic!("unexpected owner {other}"),
                }
            }
            assert_eq!(replay_in(&draft, &draft, Some(&d)), Vec::<String>::new());
            let errors = replay_in(&old, &draft, Some(&d));
            assert_eq!(errors.len(), 2);
            assert!(errors.iter().any(|e| e.contains("meaning changed")));
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains("canonical output bytes changed"))
            );
        }
        let logical = Snapshot::export(&LogicalContract::descriptor()).unwrap();
        assert!(logical.nodes.iter().all(|n| n.examples.is_none()));
    }

    #[test]
    fn mixed_scalar_dispatch_and_history() {
        for input in [r"7", r#""id:7""#, r#"  "id:\u0037""#] {
            let id = json::decode::<LocalId>(input.as_bytes()).unwrap();
            assert_eq!(id.0, 7);
            assert_eq!(json::encode(&id).unwrap(), b"7");
        }
        for input in [
            "0",
            r#""7""#,
            r#""id:0""#,
            "null",
            "7.0",
            "-1",
            "18446744073709551616",
        ] {
            assert!(
                json::decode::<LocalId>(input.as_bytes()).is_err(),
                "{input}"
            );
        }
        let d = FirstContract::descriptor();
        let mut old = Snapshot::export(&d).unwrap();
        let node = old.nodes.iter_mut().find(|n| n.owner == "LocalId").unwrap();
        assert_eq!(node.from_str, Some(true));
        let cases = node.examples.as_mut().unwrap();
        assert_eq!(cases[1].string, None);
        assert_eq!(cases[3].string, Some(true));
        cases[3].string = Some(false);
        assert!(old.validate().is_err());
        let mut graph = Snapshot::export(&d).unwrap();
        for n in &mut graph.nodes {
            n.examples = None;
        }
        let mut numeric = graph.clone();
        let id = numeric
            .nodes
            .iter_mut()
            .find(|n| n.owner == "LocalId")
            .unwrap();
        id.from_str = None;
        let check = |old: Snapshot, mut new: Snapshot| {
            new.version = 2;
            crate::compare::check(
                &BTreeMap::from([(1, old)]),
                &BTreeSet::from([1]),
                &new,
                &mut vec![],
            )
        };
        assert_eq!(check(numeric.clone(), graph.clone()), Vec::<String>::new());
        assert!(
            check(graph, numeric)
                .iter()
                .any(|e| e.contains("removed JSON string input"))
        );
    }

    /// Current declarations deliberately lack an examples attribute.
    #[codec(via = u64, from_str)]
    #[derive(Clone, Copy, published::schema::Schema, published::schema::TryFrom)]
    #[schema(owner = "LocalId", min = 1)]
    struct LaterId(u64);

    impl std::str::FromStr for LaterId {
        type Err = std::num::ParseIntError;

        fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
            s.strip_prefix("id:")
                .unwrap_or(s)
                .parse::<std::num::NonZeroU64>()
                .map(|n| Self(n.get()))
        }
    }

    impl From<LaterId> for u64 {
        fn from(value: LaterId) -> Self {
            value.0
        }
    }

    #[codec(json, external, from_str)]
    #[derive(PartialEq, published::schema::Schema)]
    #[schema(owner = "Option", closed)]
    enum LaterChoice {
        /// Same wire tag with a changed string parser.
        #[variant(id = 1, tag = "count")]
        Count(u32),
    }

    impl std::str::FromStr for LaterChoice {
        type Err = std::num::ParseIntError;
        fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
            s.parse::<u32>().map(|n| Self::Count(n.saturating_add(1)))
        }
    }

    #[published::contract(version = 2, name = "First")]
    #[codec(json)]
    #[schema(owner = "Pair")]
    struct Later {
        /// First identifier.
        #[field(id = 1)]
        a: LaterId,

        /// Second identifier.
        #[field(id = 2)]
        b: LaterId,

        /// Optional choice.
        #[field(id = 3)]
        choice: Option<LaterChoice>,
    }

    #[test]
    fn removal_keeps_compiled_readers_and_uses_the_current_parents_graph() {
        let old = Snapshot::export(&FirstContract::descriptor()).unwrap();
        let d = LaterContract::descriptor();
        let draft = Snapshot::export(&d).unwrap();
        assert!(draft.nodes.iter().all(|n| n.examples.is_none()));
        let errors = replay_in(&old, &draft, Some(&d));
        assert_eq!(errors.len(), 3);
        assert!(errors[0].contains(r#"LocalId FromStr "7": expected rejection"#));
        assert!(errors[1].contains("Option FromStr") && errors[1].contains("meaning changed"));
        assert!(errors[2].contains("canonical output bytes changed"));
    }

    #[test]
    fn missing_enum_equality_cannot_satisfy_historical_acceptance() {
        #[codec(json, external, from_str)]
        #[derive(published::schema::Schema)]
        #[schema(closed)]
        enum NoEquality {
            #[variant(id = 1, tag = "count")]
            Count(u32),
        }
        impl std::str::FromStr for NoEquality {
            type Err = std::num::ParseIntError;
            fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
                s.parse().map(Self::Count)
            }
        }
        let parser = <NoEquality as published::schema::Schema>::JSON_PARSER.unwrap();
        assert_eq!(
            (parser.verify)(Text("7"), Some(r#"{"count":7}"#)),
            Err("historical enum examples require PartialEq")
        );
    }

    fn target() -> Snapshot {
        Snapshot::export(&TargetContract::descriptor()).unwrap()
    }

    #[test]
    fn scalar_examples_replay_across_supported_releases() {
        let bytes = include_bytes!("../../../contracts/UserId/v2.json");
        let actual = Snapshot::export(&contract_fixture::UserIdContract::descriptor()).unwrap();
        assert_eq!(crate::checked_bytes(&actual).unwrap(), bytes);
        let mut old = Snapshot::parse(bytes).unwrap();
        let mut draft = old.clone();
        draft.version = 3;
        draft.nodes[0].examples = None;
        let cases = old.nodes[0].examples.as_mut().unwrap();
        cases[0].expected.0 = Some("1".into());
        cases[1].expected.0 = None;
        cases[2].expected.0 = Some("8".into());
        cases[3].expected.0 = Some("7 ".into());
        old.validate().unwrap();
        let history = BTreeMap::from([(2, old)]);
        let check = |supported| crate::compare::check(&history, &supported, &draft, &mut vec![]);
        assert_eq!(
            check(BTreeSet::from([2])),
            [
                r#"UserId v2 TryFrom "0": expected acceptance"#,
                r#"UserId v2 TryFrom "1": expected rejection"#,
                r#"UserId v2 TryFrom "7": meaning changed"#,
                r#"UserId v2 TryFrom "7": canonical output bytes changed"#,
            ]
        );
        assert_eq!(check(BTreeSet::new()), Vec::<String>::new());
    }

    #[test]
    fn scalar_examples_require_covered_in_range_json() {
        let mut d = contract_fixture::UserIdContract::descriptor();
        let mut graph = Snapshot::export(&d).unwrap();
        d.covered = &[];
        let mut logical = Snapshot::export(&d).unwrap();
        assert!(logical.nodes[0].examples.is_none());
        logical.nodes[0]
            .examples
            .clone_from(&graph.nodes[0].examples);
        assert!(logical.validate().is_err());
        assert!(replay(&graph, &logical)[0].contains("missing example reader"));
        for invalid in ["0 1", "18446744073709551616", r#""0""#] {
            graph.nodes[0].examples.as_mut().unwrap()[0].input = invalid.into();
            assert!(graph.validate().is_err());
        }
    }

    #[test]
    fn scalar_minimum_applies_to_meaning_and_output_but_allows_rejecting_zero() {
        let graph = Snapshot::export(&contract_fixture::UserIdContract::descriptor()).unwrap();
        let node = &graph.nodes[0];
        let mut case = Example {
            string: None,
            input: "0".into(),
            canonical: None,
            expected: Nullable(None),
        };
        assert!(valid(node, std::slice::from_ref(&case)));
        case.input = "7".into();
        case.expected.0 = Some("0".into());
        assert!(!valid(node, std::slice::from_ref(&case)));
        case.canonical = Some(true);
        assert!(!valid(node, &[case]));
    }

    /// A parent inherits the registered scalar checks.
    #[published::contract(version = 1)]
    #[wire::codec(json)]
    struct Actor {
        /// Published domain in a nested position.
        #[field(id = 1)]
        id: contract_fixture::UserId,
    }

    #[test]
    fn nested_scalar_examples_follow_the_owner() {
        let mut graph = Snapshot::export(&ActorContract::descriptor()).unwrap();
        assert_eq!(graph.nodes[1].examples.as_ref().unwrap().len(), 5);
        graph.nodes[1].examples.as_mut().unwrap()[1].expected.0 = Some("2".into());
        assert!(
            replay_in(&graph, &graph, Some(&ActorContract::descriptor()))[0]
                .contains("Actor v1 UserId TryFrom")
        );
    }

    /// Only the nested declaration supplies examples.
    #[published::contract(version = 1)]
    #[wire::codec(json)]
    struct Envelope {
        /// An external enum registered separately in the publisher catalog.
        #[field(id = 1)]
        target: contract_fixture::Target,
    }

    #[test]
    fn nested_examples_follow_the_declaration_and_replay() {
        let mut draft = Snapshot::export(&EnvelopeContract::descriptor()).unwrap();
        assert!(draft.nodes[0].examples.is_none());
        assert_eq!(draft.nodes[1].examples, target().nodes[0].examples);
        let mut old = draft.clone();
        old.nodes[1].examples.as_mut().unwrap()[0].expected.0 = None;
        draft.nodes[1].examples = None;
        let errors = replay_in(&old, &draft, Some(&EnvelopeContract::descriptor()));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("Envelope v1 Target FromStr"));
    }

    #[test]
    fn supported_examples_survive_removal_from_draft_until_retired() {
        let mut old = Snapshot::parse(include_bytes!("../../../contracts/Target/v1.json")).unwrap();
        let mut draft = old.clone();
        draft.version = 3;
        draft.nodes[0].examples = None;
        let cases = old.nodes[0].examples.as_mut().unwrap();
        cases[0].expected.0 = Some(r#"{"preset":7}"#.into());
        cases[1].expected.0 = None;
        cases[2].input = "-1".into();
        let mut middle = draft.clone();
        middle.version = 2;
        let history = BTreeMap::from([(1, old), (2, middle)]);
        let check = |supported| crate::compare::check(&history, &supported, &draft, &mut vec![]);
        let errors = check(BTreeSet::from([1, 2]));
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors[0].contains(r#"Target v1 FromStr "7": meaning changed"#));
        assert!(errors[1].contains("expected rejection"));
        assert!(errors[2].contains("expected acceptance"));
        assert_eq!(check(BTreeSet::from([2])), Vec::<String>::new());
    }

    #[test]
    fn exact_output_survives_history_and_distinguishes_equivalent_json() {
        let frozen = include_bytes!("../../../contracts/Target/v2.json");
        let mut old = Snapshot::parse(frozen).unwrap();
        assert_eq!(crate::checked_bytes(&target()).unwrap(), frozen);
        let mut draft = old.clone();
        draft.version = 3;
        draft.nodes[0].examples = None;
        let cases = old.nodes[0].examples.as_mut().unwrap();
        for case in cases.iter_mut().filter(|case| case.input == "007") {
            case.expected.0 = Some(r#"{"frequency": 7}"#.into());
        }

        // Both expectations use identical spaced JSON. Only the byte check fails.
        let error = crate::checked_bytes(&old).unwrap_err();
        assert!(error.to_string().contains("canonical output bytes changed"));
        let history = BTreeMap::from([(2, old)]);
        let check = |supported| crate::compare::check(&history, &supported, &draft, &mut vec![]);
        assert_eq!(
            check(BTreeSet::from([2])),
            [r#"Target v2 FromStr "007": canonical output bytes changed"#]
        );
        assert_eq!(check(BTreeSet::new()), Vec::<String>::new());
    }

    #[test]
    fn canonical_can_share_an_input_only_with_acceptance() {
        let graph = target();
        let valid = |cases: &[Example]| valid(&graph.nodes[0], cases);
        let mut exact = Example {
            string: None,
            input: "7".into(),
            expected: Nullable(Some(r#"{"frequency":7}"#.into())),
            canonical: Some(true),
        };
        let mut semantic = exact.clone();
        semantic.canonical = None;
        assert!(valid(&[semantic.clone(), exact.clone()]));
        assert!(valid(&[exact.clone(), semantic.clone()]));
        assert!(!valid(&[exact.clone(), exact.clone()]));
        semantic.expected.0 = None;
        assert!(!valid(&[exact.clone(), semantic.clone()]));
        assert!(!valid(&[semantic, exact.clone()]));
        exact.canonical = Some(false);
        assert!(!valid(std::slice::from_ref(&exact)));
        exact.canonical = Some(true);
        exact.expected.0 = None;
        assert!(!valid(&[exact]));
    }

    #[test]
    fn rejection_requires_conversion_and_acceptance_requires_object_meaning() {
        let verify = TargetContract::descriptor().examples.unwrap().verify;
        let mut case = Example {
            string: None,
            input: "x".repeat(json::Limits::default().string_bytes + 1),
            canonical: None,
            expected: Nullable(None),
        };
        assert_eq!(
            verify(Text(&case.input), case.expected.0.as_deref()),
            Err("input failed before conversion")
        );
        case.input = "7".into();
        case.expected.0 = Some("{}".into());
        assert_eq!(
            verify(Text(&case.input), case.expected.0.as_deref()),
            Err("expected object unreadable")
        );
    }

    #[test]
    fn snapshot_rejects_oversized_escaped_evidence_before_creating_files() {
        let mut draft = target();
        let cases = draft.nodes[0].examples.as_mut().unwrap();
        for suffix in ["a", "b"] {
            cases.push(Example {
                string: None,
                input: "\0".repeat(800 * 1024) + suffix,
                canonical: None,
                expected: Nullable(None),
            });
        }
        assert_eq!(replay(&draft, &draft), Vec::<String>::new());
        let error = crate::checked_bytes(&draft).unwrap_err();
        assert!(
            error.downcast_ref::<json::DecodeError>().is_some(),
            "{error}"
        );
    }

    #[test]
    fn examples_require_unique_inputs_and_a_live_parser() {
        let mut draft = target();
        let old = draft.clone();
        let cases = draft.nodes[0].examples.as_mut().unwrap();
        cases.push(cases[0].clone());
        assert!(draft.validate().is_err());
        draft = old.clone();
        draft.nodes[0].external.as_mut().unwrap().from_str = false;
        assert!(draft.validate().is_err());
        assert!(replay(&old, &draft)[0].contains("missing example reader"));
        let mut logical = TargetContract::descriptor();
        logical.covered = &[];
        assert!(
            Snapshot::export(&logical).unwrap().nodes[0]
                .examples
                .is_none()
        );
    }
}
