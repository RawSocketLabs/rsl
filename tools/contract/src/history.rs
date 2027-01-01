//! Read immutable baseline blobs and candidate files independently.
use crate::{
    Result,
    compare::compare,
    model::{Snapshot, valid_name},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

/// One contract's complete history, separate from the support policy.
#[derive(Default)]
pub(crate) struct History {
    /// Immutable snapshots in release order.
    releases: BTreeMap<u32, Snapshot>,

    /// Distinguish explicit retirement of all releases from deleted evidence.
    has_policy: bool,

    /// Supported versions chosen in a reviewed change.
    supported: BTreeSet<u32>,
}

/// All evidence keyed by publication name.
type Catalog = BTreeMap<String, History>;

/// Resolve a revision once before enumerating any blobs.
fn git(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git").args(args).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(output.stdout)
}

/// Resolve paths relative to the repository root for both Git and disk.
pub(crate) fn require_root() -> Result<()> {
    if git(&["rev-parse", "--show-prefix"])?
        .iter()
        .any(|b| *b != b'\n')
    {
        return Err("run contract from the Git worktree root".into());
    }
    Ok(())
}

/// Read the base even if the entire working directory was deleted.
fn baseline(base: &str) -> Result<Catalog> {
    if base.trim().is_empty() {
        return Err("missing comparison base".into());
    }
    let sha = String::from_utf8(git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{base}^{{commit}}"),
    ])?)?;
    let entries = git(&["ls-tree", "-rz", sha.trim(), "--", "contracts"])?;
    let mut catalog = Catalog::new();
    for line in entries.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let (meta, path) = std::str::from_utf8(line)?
            .split_once('\t')
            .ok_or("invalid tree entry")?;
        let object = meta
            .strip_prefix("100644 blob ")
            .or_else(|| meta.strip_prefix("100755 blob "))
            .ok_or("expected regular contract file")?;
        let path = path
            .strip_prefix("contracts/")
            .ok_or("invalid history path")?;
        insert(&mut catalog, path, &git(&["cat-file", "blob", object])?)?;
    }
    for (name, h) in &catalog {
        if !h.has_policy
            || h.releases.is_empty()
            || !h.supported.iter().all(|v| h.releases.contains_key(v))
        {
            return Err(format!("{name}: incomplete base history or invalid policy").into());
        }
    }
    Ok(catalog)
}

/// Only directories and ordinary files are evidence.
fn candidate() -> Result<Catalog> {
    let mut catalog = Catalog::new();
    let root = Path::new("contracts");
    if !root.try_exists()? {
        return Ok(catalog);
    }
    if !root.symlink_metadata()?.is_dir() {
        return Err("expected contracts directory".into());
    }
    for dir in fs::read_dir(root)? {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            return Err("unexpected contract root file".into());
        }
        for file in fs::read_dir(dir.path())? {
            let file = file?;
            if !file.file_type()?.is_file() {
                return Err("expected regular history file".into());
            }
            let path = file.path();
            let relative = path
                .strip_prefix(root)?
                .to_str()
                .ok_or("non-UTF8 history path")?;
            insert(&mut catalog, relative, &fs::read(&path)?)?;
        }
    }
    Ok(catalog)
}

/// Parse a support list with no implicit window or fallback.
fn policy(bytes: &[u8]) -> Result<BTreeSet<u32>> {
    let doc = toml_edit::Document::parse(std::str::from_utf8(bytes)?)?;
    let list = doc
        .get("supported")
        .and_then(toml_edit::Item::as_array)
        .ok_or("expected supported array")?;
    if doc.len() != 1 {
        return Err("expected only the supported list".into());
    }
    let mut result = BTreeSet::new();
    for value in list {
        let version = u32::try_from(value.as_integer().ok_or("expected integer version")?)?;
        if version == 0 || !result.insert(version) {
            return Err("invalid or duplicate supported release".into());
        }
    }
    Ok(result)
}

/// Check path identity against decoded evidence.
fn insert(catalog: &mut Catalog, path: &str, bytes: &[u8]) -> Result<()> {
    let (name, file) = path.split_once('/').ok_or("missing contract directory")?;
    if !valid_name(name) {
        return Err("invalid publication directory".into());
    }
    let h = catalog.entry(name.into()).or_default();
    if file == "support.toml" {
        h.supported = policy(bytes)?;
        h.has_policy = true;
    } else {
        let s = Snapshot::parse(bytes).map_err(|e| format!("{path}: {e}"))?;
        if s.name != name || file != format!("v{}.json", s.version) {
            return Err(format!("{path}: identity mismatch").into());
        }
        h.releases.insert(s.version, s);
    }
    Ok(())
}

/// Separate semantic incompatibilities from operational notices.
#[derive(Default)]
pub(crate) struct Report {
    /// Directional compatibility failures.
    pub errors: Vec<String>,

    /// Coverage gaps and unpublished drafts.
    pub notices: Vec<String>,
}

/// Reconcile the compiled catalog with the frozen base and proposed evidence.
pub(crate) fn check(
    base: &str,
    drafts: &BTreeMap<String, Snapshot>,
    publish: bool,
) -> Result<Report> {
    let old = baseline(base)?;
    let new = candidate()?;
    reconcile(&old, &new, drafts, publish)
}

/// Validate evidence before allowing support changes to take effect.
fn reconcile(
    old: &Catalog,
    new: &Catalog,
    drafts: &BTreeMap<String, Snapshot>,
    publish: bool,
) -> Result<Report> {
    for name in old.keys().chain(new.keys()) {
        if !drafts.contains_key(name) {
            return Err(format!("{name}: missing compiled export").into());
        }
    }
    let empty = History::default();
    let mut report = Report::default();
    let mut retiring = false;
    let mut adding = false;
    for (name, draft) in drafts {
        let before = old.get(name).unwrap_or(&empty);
        let after = new.get(name).unwrap_or(&empty);
        for (v, frozen) in &before.releases {
            if after.releases.get(v) != Some(frozen) {
                return Err(format!("{name} v{v}: frozen snapshot changed or deleted").into());
            }
        }
        if after
            .releases
            .keys()
            .any(|v| *v != draft.version && !before.releases.contains_key(v))
        {
            return Err(format!("{name}: unexpected snapshot outside compiled release").into());
        }
        if before.releases.keys().any(|v| *v > draft.version) {
            return Err(format!("{name}: stale publication version").into());
        }
        let fresh = !before.releases.contains_key(&draft.version);
        adding |= fresh;
        retiring |= !before.supported.is_subset(&after.supported);
        if after
            .supported
            .difference(&before.supported)
            .any(|v| *v != draft.version || !fresh)
        {
            return Err(format!("{name}: unsupported policy addition").into());
        }
        if after
            .releases
            .get(&draft.version)
            .is_some_and(|s| s != draft)
        {
            return Err(format!(
                "{name} v{}: stale snapshot or conflicting version claim",
                draft.version
            )
            .into());
        }
        if !after.releases.contains_key(&draft.version) {
            if publish || !fresh || after.supported != before.supported {
                return Err(format!("{name} v{}: missing snapshot", draft.version).into());
            }
            report
                .notices
                .push(format!("{name} v{} unpublished", draft.version));
        } else if !after.has_policy || (fresh && !after.supported.contains(&draft.version)) {
            return Err(format!("{name}: current version missing from support list").into());
        }
        if draft.json.0.is_none() {
            report
                .notices
                .push(format!("{name}: logical only, no wire formats covered"));
        } else {
            report
                .notices
                .push(format!("{name}: JSON byte limit uncovered"));
        }
        report
            .errors
            .extend(compare(&before.releases, &before.supported, draft));
    }
    if adding && retiring {
        return Err("retire supported releases in a separate reviewed change".into());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_export_and_concurrent_claim() {
        let mut frozen = Catalog::new();
        insert(
            &mut frozen,
            "Event/v1.json",
            include_bytes!("../../../contracts/Event/v1.json"),
        )
        .unwrap();
        insert(&mut frozen, "Event/support.toml", b"supported = [1]").unwrap();
        assert!(
            reconcile(&frozen, &Catalog::new(), &BTreeMap::new(), true)
                .err()
                .unwrap()
                .to_string()
                .contains("missing compiled export")
        );
        let mut changed = frozen["Event"].releases[&1].clone();
        changed.fields[0].unsigned = 32;
        let drafts = BTreeMap::from([("Event".into(), changed)]);
        assert!(
            reconcile(&frozen, &frozen, &drafts, true)
                .err()
                .unwrap()
                .to_string()
                .contains("conflicting version claim")
        );
    }
}
