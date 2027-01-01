//! Source-level assignment for one explicitly selected declaration.
use crate::{
    Result,
    history::{self, Report},
};
use std::{collections::BTreeSet, fs, io::Write, path::Path};
use syn::{Attribute, Item, ext::IdentExt, spanned::Spanned};

/// Edit only after the complete declaration and its history have passed checks.
pub(crate) fn run(file: &Path, owner: &str, base: &str) -> Result<Report> {
    if !file.symlink_metadata()?.is_file() {
        return Err("expected a regular Rust source file".into());
    }
    let source = fs::read_to_string(file)?;
    let sha = history::resolve(base)?;
    let (mut known, retired) = history::assignment(&sha, owner)?;
    if let Some(old) = history::original(file, &sha)? {
        if let Some(previous) = scan(&old, owner)? {
            known.extend(previous.used);
        }
    }
    let revised = assign(&source, owner, &known, &retired)?;
    if revised != source {
        let mut staged =
            tempfile::NamedTempFile::new_in(file.parent().ok_or("invalid file path")?)?;
        staged.write_all(revised.as_bytes())?;
        staged
            .as_file()
            .set_permissions(file.metadata()?.permissions())?;
        if fs::read_to_string(file)? != source {
            return Err("source changed during assignment".into());
        }
        staged.persist(file)?;
    }
    Ok(Report {
        notices: vec![format!("{owner}: ID assignment complete")],
        errors: vec![],
    })
}

/// Resolve explicit owner overrides before matching a top-level declaration.
fn matches_owner(attrs: &[Attribute], name: &syn::Ident, owner: &str) -> Result<bool> {
    let mut key = name.unraw().to_string();
    for attr in attrs {
        let path = attr.path().segments.last().ok_or("empty attribute")?;
        if path.ident == "contract" || path.ident == "schema" {
            for meta in attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )? {
                if let syn::Meta::NameValue(pair) = meta {
                    if pair.path.is_ident("owner") || pair.path.is_ident("name") {
                        let syn::Expr::Lit(value) = pair.value else {
                            return Err("expected literal name".into());
                        };
                        let syn::Lit::Str(value) = value.lit else {
                            return Err("expected string name".into());
                        };
                        key = value.value();
                    }
                }
            }
        }
    }
    Ok(key == owner)
}

/// Locations and identities collected before any source mutation.
struct Selection {
    /// Attribute to insert.
    kind: &'static str,

    /// IDs present in the selected declaration.
    used: BTreeSet<u32>,

    /// Insertion positions in source order.
    missing: Vec<usize>,
}

fn scan(source: &str, owner: &str) -> Result<Option<Selection>> {
    if source.starts_with('\u{feff}') || source.starts_with("#!") && !source.starts_with("#![") {
        return Err("BOM or shebang requires manual assignment".into());
    }
    let file = syn::parse_file(source)?;
    let mut selection = None;
    for item in &file.items {
        let (kind, members) = match item {
            Item::Struct(s) if matches_owner(&s.attrs, &s.ident, owner)? => {
                let syn::Fields::Named(fields) = &s.fields else {
                    return Err("expected named fields".into());
                };
                (
                    "field",
                    fields
                        .named
                        .iter()
                        .map(|f| (f.span(), &f.attrs, None))
                        .collect::<Vec<_>>(),
                )
            }
            Item::Enum(e) if matches_owner(&e.attrs, &e.ident, owner)? => (
                "variant",
                e.variants
                    .iter()
                    .map(|v| (v.span(), &v.attrs, Some(v)))
                    .collect(),
            ),
            _ => continue,
        };
        if selection.replace((kind, members)).is_some() {
            return Err("ambiguous owner".into());
        }
    }
    let Some((kind, members)) = selection else {
        return Ok(None);
    };
    let mut used = BTreeSet::new();
    let mut missing = Vec::new();
    for (span, attrs, variant) in members {
        if attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        {
            return Err("conditional members need manual IDs".into());
        }
        let id = if let Some(v) = variant {
            let meta = macro_support::variant(v)?;
            if meta.unknown.is_some() {
                continue;
            }
            meta.id
        } else {
            macro_support::field_options(attrs)?.id.map(|p| p.0)
        };
        if let Some(n) = id {
            if !used.insert(n) {
                return Err(format!("{owner}: duplicate ID {n}").into());
            }
        } else {
            missing.push(span.byte_range().start);
        }
    }
    Ok(Some(Selection {
        kind,
        used,
        missing,
    }))
}

/// Preserve source bytes except for inserted annotations. No partial edits on ambiguity.
fn assign(
    source: &str,
    owner: &str,
    known: &BTreeSet<u32>,
    retired: &BTreeSet<u32>,
) -> Result<String> {
    let Selection {
        kind,
        used,
        missing,
    } = scan(source, owner)?.ok_or("owner not found in top-level declarations")?;
    if !used.is_disjoint(retired) {
        return Err("retired ID".into());
    }
    if !missing.is_empty() && known.difference(retired).any(|n| !used.contains(n)) {
        return Err(
            format!("{owner}: ambiguous rename or replacement, specify the ID manually").into(),
        );
    }
    let mut result = source.to_owned();
    let mut next = used
        .iter()
        .chain(known)
        .chain(retired)
        .max()
        .copied()
        .unwrap_or(0);
    let mut edits = Vec::new();
    for pos in missing {
        next = next.checked_add(1).ok_or("ID space exhausted")?;
        let before = source.get(..pos).ok_or("invalid source span")?;
        let indent = before.rsplit('\n').next().unwrap_or_default();
        let separator = if indent.trim().is_empty() {
            format!("\n{indent}")
        } else {
            " ".to_owned()
        };
        edits.push((pos, format!("#[{kind}(id = {next})]{separator}")));
    }
    for (pos, text) in edits.into_iter().rev() {
        result.insert_str(pos, &text);
    }
    let verified = scan(&result, owner)?.ok_or("edited owner not found")?;
    if !verified.missing.is_empty() || !used.is_subset(&verified.used) {
        return Err("assignment verification failed".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_comments_and_stop_on_ambiguity() {
        let source = "struct S {\n    /// Δ\n    #[field(unit = \"ms\")]\n    count: u32,\n}";
        let next = assign(source, "S", &BTreeSet::new(), &BTreeSet::from([3])).unwrap();
        assert_eq!(next, source.replace("/// Δ", "#[field(id = 4)]\n    /// Δ"));
        assert!(assign(source, "S", &BTreeSet::from([3]), &BTreeSet::new()).is_err());
        let variants = "enum State { Paused(u32) }";
        assert!(assign(variants, "State", &BTreeSet::from([3]), &BTreeSet::new()).is_err());
        assert_eq!(
            assign(variants, "State", &BTreeSet::new(), &BTreeSet::new()).unwrap(),
            "enum State { #[variant(id = 1)] Paused(u32) }"
        );
    }
}

#[test]
fn fallback_is_not_numbered() {
    let source = r#"enum Event { #[variant(id=3, tag="ready")] Ready, Count(u32), #[unknown(discard)] Other }"#;
    let updated = assign(source, "Event", &BTreeSet::new(), &BTreeSet::new()).unwrap();
    assert!(updated.contains("id = 4"));
    assert!(!updated.contains("id = 5"));
}
