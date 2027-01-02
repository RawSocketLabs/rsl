//! Freeze independent typed expectations and exercise the compiled JSON reader.
use crate::model::{Node, Nullable, Snapshot};
use wire::codec;
#[cfg(feature = "publisher")]
use {crate::Result, published::schema::Type};

/// A string or integer input and its expected meaning, output or rejection.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Example {
    /// Unescaped enum string contents or a complete unsigned JSON number.
    pub input: String,

    /// True only for byte-exact writer checks. Omitted for original cases.
    pub canonical: Option<bool>,

    /// Encoded typed value, literal canonical output, or null for rejection.
    pub expected: Nullable<String>,
}

/// The node determines whether the input is a quoted string or a raw integer.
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
        if scalar && !integer(&case.input, 0) {
            return false;
        }
        if let Some(value) = &case.expected.0 {
            if scalar && !integer(value, node.minimum.unwrap_or(0))
                || !scalar && !value.starts_with('{')
            {
                return false;
            }
        }
        match (case.canonical, case.expected.0.is_some()) {
            (None, false) => semantic.insert(&case.input) && exact.insert(&case.input),
            (None, true) => semantic.insert(&case.input),
            (Some(true), true) => exact.insert(&case.input),
            _ => false,
        }
    })
}

/// Use the declaring type's examples wherever that owner occurs in the graph.
#[cfg(feature = "publisher")]
fn suite(owner: &str) -> Option<(&'static published::ParserExamples, std::any::TypeId)> {
    crate::PUBLISHER.iter().find_map(|d| {
        let examples = d.examples.as_ref()?;
        let definition = d.graph.root().definition();
        (definition.owner() == owner).then_some((examples, definition.id()))
    })
}

#[cfg(feature = "publisher")]
pub(crate) fn export(ty: Type<'_>) -> Result<Option<Vec<Example>>> {
    use published::Example::{Accept, Canonical, Reject};

    let Some((suite, declaration)) = suite(ty.definition().owner()) else {
        return Ok(None);
    };
    if ty.definition().id() != declaration || ty.arguments().len() != 0 {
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
                Example {
                    input: input.into(),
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
        if let Some((suite, _)) = suite(&node.owner).filter(|_| {
            draft
                .nodes
                .iter()
                .any(|n| n.owner == node.owner && kind.is_some() && reader(n) == kind)
        }) {
            for case in cases {
                let result = match (case.canonical, case.expected.0.as_deref()) {
                    (Some(true), Some(output)) => (suite.canonical)(&case.input, output),
                    (None, expected) => (suite.verify)(&case.input, expected),
                    _ => Err("invalid canonical example"),
                };
                if let Err(reason) = result {
                    errors.push(format!("{label} {:?}: {reason}", case.input));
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
    use wire::json;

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
        assert!(replay(&graph, &graph)[0].contains("Actor v1 UserId TryFrom"));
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
        let errors = replay(&old, &draft);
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
            input: "x".repeat(json::Limits::default().string_bytes + 1),
            canonical: None,
            expected: Nullable(None),
        };
        assert_eq!(
            verify(&case.input, case.expected.0.as_deref()),
            Err("input failed before conversion")
        );
        case.input = "7".into();
        case.expected.0 = Some("{}".into());
        assert_eq!(
            verify(&case.input, case.expected.0.as_deref()),
            Err("expected object unreadable")
        );
    }

    #[test]
    fn snapshot_rejects_oversized_escaped_evidence_before_creating_files() {
        let mut draft = target();
        let cases = draft.nodes[0].examples.as_mut().unwrap();
        for suffix in ["a", "b"] {
            cases.push(Example {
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
