//! Host driver for compiled publication snapshots and compatibility checks.
#![forbid(unsafe_code)]

mod assign;
mod compare;
mod examples;
mod history;
mod model;

use history::Report;
use model::Snapshot;
use std::{collections::BTreeMap, env, fs, io::Write, path::Path, process::ExitCode};
use wire::{codec, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Keep the compiled graph of each publication available for historical replay.
#[cfg(feature = "publisher")]
static PUBLISHER: std::sync::LazyLock<Vec<published::Descriptor>> =
    std::sync::LazyLock::new(|| contract_fixture::catalog().into());

/// Collect explicit roots, rejecting collisions before accessing history.
#[cfg(feature = "publisher")]
fn catalog() -> Result<BTreeMap<String, Snapshot>> {
    let mut roots = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for d in PUBLISHER.iter() {
        for ty in d.graph.types().filter(|ty| {
            matches!(
                ty.kind(),
                published::schema::Kind::Struct
                    | published::schema::Kind::Enum(_)
                    | published::schema::Kind::Newtype { .. }
            )
        }) {
            let definition = ty.definition();
            if owners
                .insert(definition.owner(), definition.id())
                .is_some_and(|old| old != definition.id())
            {
                return Err(format!(
                    "ambiguous owner {}, set #[schema(owner = ...)]",
                    definition.owner()
                )
                .into());
            }
        }
        let s = Snapshot::export(d)?;
        if roots.insert(s.name.clone(), s).is_some() {
            return Err("duplicate published name".into());
        }
    }
    Ok(roots)
}

#[cfg(not(feature = "publisher"))]
fn catalog() -> Result<BTreeMap<String, Snapshot>> {
    Err("enable publisher for check and snapshot".into())
}

/// Exercise the published inputs before creating any history files.
fn checked_bytes(s: &Snapshot) -> Result<Vec<u8>> {
    if let Some(error) = examples::replay(s, s).into_iter().next() {
        return Err(error.into());
    }

    // Escaping examples can exceed the history reader budget even when each input fits.
    let data = s.bytes()?;
    Snapshot::parse(&data)?;
    Ok(data)
}

/// Create a snapshot exclusively. Policy remains an explicit review action.
fn snapshot(s: &Snapshot) -> Result<Report> {
    let data = checked_bytes(s)?;
    let dir = Path::new("contracts").join(&s.name);
    for path in [Path::new("contracts"), dir.as_path()] {
        if !path.try_exists()? {
            fs::create_dir(path)?;
        }
        if !path.symlink_metadata()?.is_dir() {
            return Err("expected ordinary publication directory".into());
        }
    }
    let path = dir.join(format!("v{}.json", s.version));
    let mut file = fs::File::create_new(&path)?;
    file.write_all(&data)?;
    Ok(Report {
        errors: vec![],
        notices: vec![format!(
            "Created {}. Add {} to supported in {}",
            path.display(),
            s.version,
            dir.join("support.toml").display()
        )],
    })
}

/// Parse the small command surface. Never infer a review base.
fn run(args: &[String]) -> Result<Report> {
    history::require_root()?;
    if let [cmd, file, owner, flag, base] = args {
        if cmd == "assign" && flag == "--base" {
            return assign::run(Path::new(file), owner, base);
        }
    }
    let roots = catalog()?;
    match args {
        [cmd, name] if cmd == "snapshot" => snapshot(roots.get(name).ok_or("unknown publication")?),
        [cmd, flag, base, rest @ ..]
            if cmd == "check" && flag == "--base" && (rest.is_empty() || rest == ["--publish"]) =>
        {
            history::check(base, &roots, !rest.is_empty())
        }
        _ => Err(
            "usage: contract check --base REV [--publish] [--json] | contract snapshot NAME | contract assign FILE OWNER --base REV".into(),
        ),
    }
}

/// Machine-readable output uses the same status codes as the process.
#[codec(json)]
struct Output {
    /// 0 compatible, 1 incompatible, 2 invalid evidence or execution failure.
    status: u8,

    /// Coverage notices.
    notices: Vec<String>,

    /// Failures in deterministic order.
    errors: Vec<String>,
}

fn main() -> ExitCode {
    let mut args: Vec<_> = env::args().skip(1).collect();
    let machine = args.last().is_some_and(|a| a == "--json");
    if machine {
        args.pop();
    }
    let output = match run(&args) {
        Ok(report) => Output {
            status: u8::from(!report.errors.is_empty()),
            errors: report.errors,
            notices: report.notices,
        },
        Err(e) => Output {
            status: 2,
            errors: vec![e.to_string()],
            notices: vec![],
        },
    };
    let status = output.status;
    if print_report(output, machine).is_err() {
        return ExitCode::from(2);
    }
    ExitCode::from(status)
}

/// Keep machine output parseable even for evidence errors.
fn print_report(output: Output, machine: bool) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    if machine {
        let Ok(bytes) = json::encode(&output) else {
            return Err("could not encode report".into());
        };
        stdout.write_all(&bytes)?;
        writeln!(stdout)?;
    } else {
        for notice in output.notices {
            writeln!(stdout, "{notice}")?;
        }
        for error in output.errors {
            writeln!(std::io::stderr(), "FAIL  {error}")?;
        }
    }
    Ok(())
}
