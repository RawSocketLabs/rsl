//! Freeze independent typed expectations and exercise the compiled JSON reader.
use crate::model::{Nullable, Snapshot};
use wire::codec;
#[cfg(feature = "publisher")]
use {crate::Result, published::schema::Type};

/// Raw string contents and the expected external object, or null for rejection.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Example {
    /// Unescaped input to the parser.
    pub input: String,

    /// True only for byte-exact writer checks. Omitted for original cases.
    pub canonical: Option<bool>,

    /// Encoded typed value, literal canonical output, or null for rejection.
    pub expected: Nullable<String>,
}

/// Each input can promise both a value and exact output. Rejection precludes either.
pub(crate) fn valid(cases: &[Example]) -> bool {
    let mut semantic = std::collections::BTreeSet::new();
    let mut exact = std::collections::BTreeSet::new();
    !cases.is_empty()
        && cases
            .iter()
            .all(|case| match (case.canonical, case.expected.0.as_deref()) {
                (None, None) => semantic.insert(&case.input) && exact.insert(&case.input),
                (None, Some(object)) => object.starts_with('{') && semantic.insert(&case.input),
                (Some(true), Some(object)) => object.starts_with('{') && exact.insert(&case.input),
                _ => false,
            })
}

/// Use the declaring enum's examples wherever that owner occurs in the graph.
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
        let label = format!("{} FromStr", label(source, &node.owner));
        #[cfg(feature = "publisher")]
        if let Some((suite, _)) = suite(&node.owner).filter(|_| {
            draft
                .nodes
                .iter()
                .any(|n| n.owner == node.owner && n.external.is_some_and(|e| e.from_str))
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
