//! Freeze independent typed expectations and exercise the compiled JSON reader.
use crate::model::{Nullable, Snapshot};
use wire::codec;
#[cfg(feature = "publisher")]
use {
    crate::Result,
    published::schema::{Schema, Type},
    wire::json,
};

/// Raw string contents and the expected external object, or null for rejection.
#[codec(json)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Example {
    /// Unescaped input to the parser.
    pub input: String,

    /// JSON object encoded from the publisher's typed value.
    pub expected: Nullable<String>,
}

/// Host-only registration. No executable data enters the snapshot.
#[cfg(feature = "publisher")]
struct Suite {
    /// Reject an unrelated schema using the same owner key.
    declaration: std::any::TypeId,

    /// Produce examples without invoking the parser under test.
    freeze: Box<dyn Fn() -> Result<Vec<Example>>>,

    /// Check both current and historical evidence with today's reader.
    verify: fn(&Example) -> std::result::Result<(), &'static str>,
}

#[cfg(feature = "publisher")]
fn suite(owner: &str) -> Option<Suite> {
    use contract_fixture::{TARGET_EXAMPLES, Target};
    (owner == Target::OWNER).then(|| register(TARGET_EXAMPLES))
}

#[cfg(feature = "publisher")]
fn register<T>(cases: &'static [(&str, Option<T>)]) -> Suite
where
    T: Schema + PartialEq + json::Encode + for<'de> json::Decode<'de>,
{
    Suite {
        declaration: T::declaration(),
        freeze: Box::new(move || {
            cases
                .iter()
                .map(|(input, value)| {
                    let bytes = value.as_ref().map(json::encode).transpose()?;
                    Ok(Example {
                        input: (*input).into(),
                        expected: Nullable(bytes.map(String::from_utf8).transpose()?),
                    })
                })
                .collect()
        }),
        verify: verify::<T>,
    }
}

#[cfg(feature = "publisher")]
fn verify<T: PartialEq + for<'de> json::Decode<'de>>(
    case: &Example,
) -> std::result::Result<(), &'static str> {
    let input = json::encode(&case.input).map_err(|_| "could not encode example")?;
    match (json::decode::<T>(&input), &case.expected.0) {
        (Ok(actual), Some(object)) => {
            let expected =
                json::decode::<T>(object.as_bytes()).map_err(|_| "expected object unreadable")?;
            if actual != expected {
                return Err("meaning changed");
            }
            Ok(())
        }
        (Ok(_), None) => Err("expected rejection"),
        (Err(e), None) if matches!(e.kind, json::ErrorKind::Conversion(_)) => Ok(()),
        (Err(_), None) => Err("input failed before conversion"),
        (Err(_), Some(_)) => Err("expected acceptance"),
    }
}

#[cfg(feature = "publisher")]
pub(crate) fn export(ty: Type<'_>) -> Result<Option<Vec<Example>>> {
    let Some(suite) = suite(ty.definition().owner()) else {
        return Ok(None);
    };
    if ty.definition().id() != suite.declaration || ty.arguments().len() != 0 {
        return Err("parser examples require the registered concrete declaration".into());
    }
    let cases = (suite.freeze)()?;
    Ok((!cases.is_empty()).then_some(cases))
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
        if let Some(suite) = suite(&node.owner).filter(|_| {
            draft
                .nodes
                .iter()
                .any(|n| n.owner == node.owner && n.external.is_some_and(|e| e.from_str))
        }) {
            for case in cases {
                if let Err(reason) = (suite.verify)(case) {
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
    use contract_fixture::{Target, TargetContract};
    use std::collections::{BTreeMap, BTreeSet};

    fn target() -> Snapshot {
        Snapshot::export(&TargetContract::descriptor()).unwrap()
    }

    #[test]
    fn supported_examples_survive_removal_from_draft_until_retired() {
        let mut old = target();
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
    fn rejection_requires_conversion_and_acceptance_requires_object_meaning() {
        let mut case = Example {
            input: "x".repeat(json::Limits::default().string_bytes + 1),
            expected: Nullable(None),
        };
        assert_eq!(
            verify::<Target>(&case),
            Err("input failed before conversion")
        );
        case.input = "7".into();
        case.expected.0 = Some("{}".into());
        assert_eq!(verify::<Target>(&case), Err("expected object unreadable"));
    }

    #[test]
    fn snapshot_rejects_oversized_escaped_evidence_before_creating_files() {
        let mut draft = target();
        let cases = draft.nodes[0].examples.as_mut().unwrap();
        for suffix in ["a", "b"] {
            cases.push(Example {
                input: "\0".repeat(800 * 1024) + suffix,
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
