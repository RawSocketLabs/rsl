//! Generate ordinary Rust source from a BPF object or selected BTF fields.
//!
//! Enable `bindings` in a **build dependency**. The generator performs
//! no I/O. With `build`, `build::bindings` also publishes the source next
//! to a compiled object. The generated host uses `loader` at runtime.
//! A field-only consumer needs just `btf`.
//!
//! ```no_run
//! use rsl_ebpf::{bindings::Generator, image::Image};
//! # fn generate(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
//! let source = Generator::default().object(&Image::parse(bytes)?)?;
//! std::fs::write("observer.rs", source)?;
//! # Ok(())
//! # }
//! ```
//!
//! The generated functions contain checked symbol names and static
//! widths. `Observer` attaches to a target named in the producer, while the
//! single-step installers take it as an argument. Normal linking, global
//! validation, the verifier and the ownership of live links are unchanged.
//! See the [walkthrough](https://github.com/RawSocketLabs/rsl/blob/main/observability/ebpf/guide/bindings.md).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

use crate::btf;
use crate::image::{self, Entry, Image, Inventory, MapSection, Place, Structure};

mod fields;
mod hooks;
mod object;
mod observer;

/// A malformed input or a declaration that cannot be rendered unambiguously.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The BPF object failed offline inventory.
    #[error("reading BPF declarations: {0}")]
    Image(#[from] image::Error),

    /// A selected struct or field failed BTF lookup.
    #[error("resolving BTF field: {0}")]
    Btf(#[from] btf::Error),

    /// An invalid external crate path or empty identifier.
    #[error("invalid binding name {0:?}")]
    Name(String),

    /// Distinct inputs would become the same Rust identifier in one module.
    #[error("duplicate generated identifier {0}")]
    Collision(String),

    /// The selected BTF field has no supported scalar representation.
    #[error("expected a whole integer or enum field at {0:?}")]
    Field(String),

    /// An event type was given for a name that is not a ring or an arena in
    /// the object.
    #[error("no ring or arena named {0:?}")]
    Ring(String),

    /// A `struct_ops` function that no structure in the object uses.
    #[error("no structure uses the function {0:?}")]
    Program(String),

    /// A bound on input names, requested fields or generated source was exceeded.
    #[error("exceeded limit for binding {0}")]
    Limit(&'static str),
}

/// Programs that the host uses one by one. It uses the `struct_ops` functions
/// through their structures.
fn programs(inventory: &Inventory) -> Result<Vec<(&String, Entry)>, Error> {
    let used: BTreeSet<_> = inventory
        .structures
        .values()
        .flat_map(Structure::functions)
        .collect();
    let mut programs = Vec::new();
    for (name, &entry) in &inventory.programs {
        if entry.section.place() != Place::Callback {
            programs.push((name, entry));
        } else if !used.contains(name.as_str()) {
            return Err(Error::Program(name.clone()));
        }
    }
    Ok(programs)
}

/// Rust source generation, independent of Cargo and the running kernel.
/// A generator can be reused for many inputs.
#[derive(Clone, Debug)]
pub struct Generator {
    /// Validated, absolute Rust path to the runtime crate or facade module.
    runtime: String,

    /// Rust path of the record type, by ring name.
    events: BTreeMap<String, String>,
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            runtime: "::rsl_ebpf".into(),
            events: BTreeMap::new(),
        }
    }
}

/// A single generated namespace. Do not silently choose between colliding
/// spellings, even when both would have the same Rust type.
#[derive(Default)]
struct Names(BTreeSet<String>);

impl Names {
    fn insert(&mut self, raw: &str) -> Result<String, Error> {
        if raw.len() > 255 {
            return Err(Error::Limit("name length"));
        }
        let mut name = String::new();
        let mut boundary = false;
        for byte in raw.bytes() {
            if byte.is_ascii_alphanumeric() {
                if boundary && !name.is_empty() {
                    name.push('_');
                }
                name.push(char::from(byte.to_ascii_lowercase()));
                boundary = false;
            } else {
                boundary = true;
            }
        }
        if name.is_empty() {
            return Err(Error::Name(raw.into()));
        }
        if !self.0.insert(name.clone()) {
            return Err(Error::Collision(name));
        }
        Ok(name)
    }
}

/// Only crate paths are interpolated as code. ELF and BTF names are
/// escaped string literals or generated suffixes prefixed by the caller.
fn path_component(name: &str) -> bool {
    let reserved = [
        "_", "Self", "abstract", "as", "async", "await", "become", "box", "break", "const",
        "continue", "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for",
        "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut",
        "override", "priv", "pub", "ref", "return", "self", "static", "struct", "super", "trait",
        "true", "try", "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while",
        "yield",
    ];
    !name.is_empty()
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !reserved.contains(&name)
}

fn emit(source: &mut String, args: fmt::Arguments<'_>) -> Result<(), Error> {
    source.write_fmt(args).expect("formatting into a String");
    if source.len() > 8 * 1024 * 1024 {
        return Err(Error::Limit("source size"));
    }
    Ok(())
}

impl Generator {
    /// Generate for a renamed dependency or facade such as `rsl::ebpf`.
    /// Supply the path without a leading `::`. Generated paths are absolute.
    ///
    /// # Errors
    ///
    /// Rejects keywords, empty components, non-ASCII identifiers, punctuation
    /// other than path separators and underscores, or more than 255 bytes.
    pub fn new(runtime: &str) -> Result<Self, Error> {
        if runtime.len() > 255 {
            return Err(Error::Limit("runtime path"));
        }
        if !runtime.split("::").all(path_component) {
            return Err(Error::Name(runtime.into()));
        }
        Ok(Self {
            runtime: format!("::{runtime}"),
            events: BTreeMap::new(),
        })
    }

    /// Emit modules named `globals`, `maps` and `programs`. Setters are
    /// generated for exported four- and eight-byte read-only values.
    /// Map accessors check the map ABI before taking ownership. Only
    /// explicit maps get accessors. Internal data maps remain in the object.
    /// Each program installer takes its own family's target parameters.
    /// A kind without a kernel link gets a `load_` function instead.
    ///
    /// Names become lowercase ASCII with punctuation runs replaced by
    /// underscores. The fixed `set_`, `take_` and `install_` prefixes keep
    /// keywords and leading digits usable. The result contains no paths,
    /// object bytes, patched values or build timestamps.
    ///
    /// # Errors
    ///
    /// Returns inventory, empty-name and collision errors. Names are
    /// limited to 255 bytes and generated source to 8 MiB.
    pub fn object(&self, image: &Image<'_>) -> Result<String, Error> {
        let inventory = image.inventory()?;
        let mut source = String::new();
        let mut names = Names::default();
        emit(
            &mut source,
            format_args!(
                "/// Width-checked global overrides.\n#[allow(dead_code)]\npub mod globals {{\n"
            ),
        )?;
        for (raw, global) in image.globals() {
            let Some(ty) = object::scalar(global.size) else {
                continue;
            };
            let name = names.insert(raw)?;
            object::global(&mut source, &self.runtime, &name, raw, ty)?;
        }
        emit(
            &mut source,
            format_args!("}}\n/// Checked map handles.\n#[allow(dead_code)]\npub mod maps {{\n"),
        )?;
        let mut names = Names::default();
        for (raw, map) in &inventory.maps {
            if matches!(map.section, MapSection::Maps | MapSection::BtfMaps) {
                let name = names.insert(raw)?;
                object::map(&mut source, &self.runtime, &name, raw, map.layout)?;
            }
        }
        emit(
            &mut source,
            format_args!(
                "}}\n/// Explicit application-selected targets.\n#[allow(dead_code)]\npub mod programs {{\n"
            ),
        )?;
        let mut names = Names::default();
        for (raw, family) in programs(&inventory)? {
            let name = names.insert(raw)?;
            object::program(&mut source, &self.runtime, &name, raw, family.section)?;
        }
        for (raw, structure) in &inventory.structures {
            let name = names.insert(raw)?;
            object::structure(&mut source, &self.runtime, &name, raw, &structure.kind)?;
        }
        emit(&mut source, format_args!("}}\n"))?;
        Ok(source)
    }
}
