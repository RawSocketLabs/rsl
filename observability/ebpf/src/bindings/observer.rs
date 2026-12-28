//! One generated type for the whole object. It only calls the generated
//! modules and the public runtime, so every check stays in one place.

use std::collections::BTreeMap;

use super::{Error, Generator, Names, emit, object, path_component};
use crate::image::{Image, MapSection, ProgramSection};

/// A global which the host can set.
struct GlobalField<'a> {
    /// Rust field name.
    field: String,

    /// Suffix of the generated setter.
    name: String,

    /// Name in the object.
    raw: &'a str,

    /// Rust type of the value.
    ty: &'static str,

    /// Value from the object, used unless the host sets another.
    initial: u64,
}

/// A map kept by the generated type.
struct MapField<'a> {
    /// Rust field name.
    field: String,

    /// Name in the object.
    raw: &'a str,

    /// Rust type of the handle.
    ty: String,

    /// Expression which takes the handle from `object`.
    take: String,
}

/// A program with the code to verify and attach it.
struct ProgramField<'a> {
    /// Rust field name in `Links` and, when needed, in `Targets`.
    field: String,

    /// Name in the object.
    raw: &'a str,

    /// Type and meaning of a target which the host supplies.
    target: Option<(&'static str, &'static str)>,

    /// What the program attaches to.
    attachment: Attachment,

    /// Needs the running kernel's type information.
    btf: bool,
}

/// The three ways to attach a verified program.
enum Attachment {
    /// One kernel link described by a `Hook` expression.
    Hook(String),

    /// One link per static site.
    Usdt,

    /// A filtered socket.
    Socket,
}

/// Turn a normalized name into a field. The result can never equal the
/// private `object_` field, since a normalized name has no final underscore
/// and `object` is not a keyword.
fn field(name: String) -> String {
    if name.as_bytes()[0].is_ascii_digit() {
        format!("_{name}")
    } else if path_component(&name) {
        name
    } else {
        format!("{name}_")
    }
}

fn program<'a>(
    raw: &'a str,
    field: String,
    family: ProgramSection,
    target: Option<&str>,
) -> ProgramField<'a> {
    use ProgramSection as S;

    // A literal from the object or the field the application fills in.
    let named = |variant: &str, rest: &str, what: &'static str| {
        let name = target.map_or_else(|| format!("targets.{field}"), |t| format!("{t:?}"));
        let missing = target.is_none().then_some(("&'a str", what));
        (
            missing,
            Attachment::Hook(format!("{variant}({name}{rest})")),
        )
    };
    let chosen = |variant: &str, ty: &'static str, what: &'static str| {
        let hook = format!("{variant}(targets.{field})");
        (Some((ty, what)), Attachment::Hook(hook))
    };
    let function = "Kernel function to observe.";
    let (target, attachment) = match family {
        S::TracePoint => {
            let event = target.and_then(|t| t.split_once('/'));
            let (category, name) = event.map_or_else(
                || (format!("targets.{field}.0"), format!("targets.{field}.1")),
                |(category, name)| (format!("{category:?}"), format!("{name:?}")),
            );
            let missing = event
                .is_none()
                .then_some(("(&'a str, &'a str)", "Tracefs category and event."));
            let hook = format!("TracePoint {{ category: {category}, event: {name} }}");
            (missing, Attachment::Hook(hook))
        }
        S::RawTracePoint => named("RawTracePoint", "", "Raw tracepoint name."),
        S::BtfTracePoint => named("BtfTracePoint", ", targets.btf", "Typed tracepoint name."),
        S::FEntry => named("FEntry", ", targets.btf", function),
        S::FExit => named("FExit", ", targets.btf", function),
        S::KProbe => named("KProbe", "", function),
        S::KRetProbe => named("KRetProbe", "", function),
        S::UProbe => chosen("UProbe", "&'a api::program::Probe<'a>", "Function entry."),
        S::URetProbe => chosen(
            "URetProbe",
            "&'a api::program::Probe<'a>",
            "Function return.",
        ),
        S::PerfEvent => chosen(
            "PerfEvent",
            "api::program::Sampling",
            "Sampling clock and rate.",
        ),
        S::TcxIngress => chosen("TcxIngress", "::core::num::NonZeroU32", "Interface index."),
        S::TcxEgress => chosen("TcxEgress", "::core::num::NonZeroU32", "Interface index."),
        S::CgroupIngress => chosen(
            "CgroupIngress",
            "::std::os::fd::BorrowedFd<'a>",
            "Open cgroup v2 directory.",
        ),
        S::CgroupEgress => chosen(
            "CgroupEgress",
            "::std::os::fd::BorrowedFd<'a>",
            "Open cgroup v2 directory.",
        ),
        S::Xdp => (
            Some((
                "(::core::num::NonZeroU32, api::program::XdpMode)",
                "Interface index and receive path.",
            )),
            Attachment::Hook(format!("Xdp(targets.{field}.0, targets.{field}.1)")),
        ),
        S::Usdt => (
            Some((
                "&'a api::program::Usdt<'a>",
                "All sites of the static event.",
            )),
            Attachment::Usdt,
        ),
        S::SocketFilter => (
            Some(("::std::net::SocketAddr", "Local address to bind.")),
            Attachment::Socket,
        ),
    };
    ProgramField {
        btf: matches!(family, S::BtfTracePoint | S::FEntry | S::FExit),
        field,
        raw,
        target,
        attachment,
    }
}

impl Generator {
    /// Name the Rust type of a ring's records. The generated `Observer`
    /// then has a `loader::Events` reader of that type in
    /// place of the ring descriptor.
    ///
    /// The path is resolved in the module that includes the source, so
    /// start it with `crate`. The type has to implement `Plain`. Usually
    /// host and kernel program share its source file.
    ///
    /// # Errors
    ///
    /// Rejects an invalid path or a second type for the same ring.
    pub fn event(mut self, ring: &str, ty: &str) -> Result<Self, Error> {
        if ty.len() > 255 {
            return Err(Error::Limit("event path"));
        }
        let parts: Vec<_> = ty.split("::").collect();
        let relative = parts
            .iter()
            .take_while(|p| matches!(**p, "crate" | "self" | "super"))
            .count();
        let ordered = parts[..relative]
            .iter()
            .enumerate()
            .all(|(i, &p)| i == 0 || p == "super" && parts[0] != "crate");
        let names = &parts[relative..];
        if !ordered || names.is_empty() || !names.iter().all(|p| path_component(p)) {
            return Err(Error::Name(ty.into()));
        }
        if self.events.insert(ring.into(), ty.into()).is_some() {
            return Err(Error::Collision(ring.into()));
        }
        Ok(self)
    }

    /// Emit `Observer`, which loads this object, owns its maps and attaches
    /// its programs. The source uses the modules of [`Self::object`] and a
    /// constant `OBJECT` with the object's bytes, all in the same module.
    /// `build::bindings` writes the three together.
    ///
    /// - `Config` has one field per global of four or eight bytes. Its
    ///   `Default` has the program's own values. Without any global,
    ///   `prepare` takes no configuration.
    /// - `Observer::prepare` links offline. `prepare_for` also resolves
    ///   CO-RE records against a target kernel.
    /// - `Observer::load` creates the maps. Each one is a public field.
    /// - `attach` verifies every program before attaching the first one, in
    ///   name order. The returned `Links` has a field per program. Dropping
    ///   it detaches them all, and `attach` can then be called again. A call
    ///   before that attaches a second set.
    /// - `Targets` has a field per program whose section names no target,
    ///   and `btf` if a program needs kernel types. If it would be empty,
    ///   `attach` takes no argument.
    ///
    /// Names are normalized as in [`Self::object`]. A Rust keyword gets a
    /// final underscore and a leading digit gets one in front.
    ///
    /// # Errors
    ///
    /// Returns inventory, empty-name and collision errors, and
    /// [`Error::Ring`] if a name given to [`Self::event`] is not a ring.
    pub fn observer(&self, image: &Image<'_>) -> Result<String, Error> {
        let inventory = image.inventory()?;
        let rt = &self.runtime;

        let mut names = Names::default();
        let mut globals = Vec::new();
        for (raw, global) in image.globals() {
            if let Some(ty) = object::scalar(global.size) {
                let name = names.insert(raw)?;
                globals.push(GlobalField {
                    field: field(name.clone()),
                    name,
                    raw,
                    ty,
                    initial: image.initial(global)?,
                });
            }
        }

        let mut names = Names::default();
        let mut events: BTreeMap<_, _> = self.events.iter().collect();
        let mut maps = Vec::new();
        for (raw, map) in &inventory.maps {
            if !matches!(map.section, MapSection::Maps | MapSection::BtfMaps) {
                continue;
            }
            let name = names.insert(raw)?;
            let (ty, take) = match events.remove(raw) {
                Some(_) if map.layout.kind != object::RING => {
                    return Err(Error::Ring(raw.clone()));
                }
                Some(event) => (
                    format!("{rt}::loader::Events<{event}>"),
                    format!("object.events({raw:?})?"),
                ),
                None => (
                    format!("{rt}::loader::{}", object::handle(map.layout)),
                    format!("maps::take_{name}(&mut object)?"),
                ),
            };
            maps.push(MapField {
                field: field(name),
                raw,
                ty,
                take,
            });
        }
        if let Some((ring, _)) = events.pop_first() {
            return Err(Error::Ring(ring.clone()));
        }

        let targets = image.targets()?;
        let mut names = Names::default();
        let mut programs = Vec::new();
        for (raw, &family) in &inventory.programs {
            let name = field(names.insert(raw)?);
            programs.push(program(
                raw,
                name,
                family,
                targets.get(raw.as_str()).copied(),
            ));
        }
        if programs.iter().any(|p| p.btf) {
            names.insert("btf")?;
        }

        let mut source = String::new();
        config(&mut source, &globals)?;
        observer(&mut source, rt, &globals, &maps)?;
        if !programs.is_empty() {
            attach(&mut source, rt, &programs)?;
        }
        Ok(source)
    }
}

fn config(source: &mut String, globals: &[GlobalField<'_>]) -> Result<(), Error> {
    if globals.is_empty() {
        return Ok(());
    }
    emit(
        source,
        format_args!(
            "/// Values fixed in the program before it is verified.\n\
             #[allow(dead_code)]\n#[derive(Clone, Copy)]\npub struct Config {{\n"
        ),
    )?;
    for GlobalField {
        field,
        raw,
        ty,
        initial,
        ..
    } in globals
    {
        emit(
            source,
            format_args!(
                "    /// Global {raw:?}. The program's own value is {initial}.\n    pub {field}: {ty},\n\n"
            ),
        )?;
    }
    emit(
        source,
        format_args!(
            "}}\n\n/// The program's own values.\n\
             #[allow(clippy::derivable_impls, clippy::unreadable_literal)]\n\
             impl ::core::default::Default for Config {{\n    fn default() -> Self {{\n        Self {{\n"
        ),
    )?;
    for GlobalField { field, initial, .. } in globals {
        emit(source, format_args!("            {field}: {initial},\n"))?;
    }
    emit(source, format_args!("        }}\n    }}\n}}\n\n"))
}

fn observer(
    source: &mut String,
    rt: &str,
    globals: &[GlobalField<'_>],
    maps: &[MapField<'_>],
) -> Result<(), Error> {
    emit(
        source,
        format_args!(
            "/// The loaded object and its maps.\n#[allow(dead_code)]\npub struct Observer {{\n"
        ),
    )?;
    for MapField { field, raw, ty, .. } in maps {
        emit(
            source,
            format_args!("    /// Map {raw:?}.\n    pub {field}: {ty},\n\n"),
        )?;
    }
    emit(
        source,
        format_args!(
            "    /// Programs waiting to be attached.\n    object_: {rt}::loader::Object,\n}}\n\n\
             #[allow(dead_code)]\nimpl Observer {{\n"
        ),
    )?;

    let (parameter, separator, argument, binding) = if globals.is_empty() {
        ("", "", "", "let globals")
    } else {
        ("config: &Config", ", ", "config", "let mut globals")
    };
    let mut values = String::new();
    for GlobalField { field, name, .. } in globals {
        emit(
            &mut values,
            format_args!(
                "        self::globals::set_{name}(&mut globals, config.{field})\n            \
                 .expect(\"invariant: each global is set once\");\n"
            ),
        )?;
    }
    emit(
        source,
        format_args!(
            r"    /// Link the object offline. No privileges are needed.
    pub fn prepare({parameter})
        -> ::core::result::Result<{rt}::image::Prepared<'static>, {rt}::image::Error>
    {{
        {rt}::image::Image::parse(OBJECT)?.bind(&Self::globals_({argument}))
    }}

    /// Link the object and resolve its CO-RE records for this kernel.
    pub fn prepare_for({parameter}{separator}kernel: &{rt}::btf::Btf<'_>)
        -> ::core::result::Result<{rt}::image::Prepared<'static>, {rt}::image::Error>
    {{
        {rt}::image::Image::parse(OBJECT)?.bind_for(&Self::globals_({argument}), kernel)
    }}

    fn globals_({parameter}) -> {rt}::globals::Globals<'static> {{
        {binding} = {rt}::globals::Globals::default();
{values}        globals
    }}

    /// Create the maps. Nothing runs before the programs are attached.
    ///
    /// Pins which this creates remain if a later step fails.
    pub fn load(plan: &{rt}::image::Prepared<'_>)
        -> ::core::result::Result<Self, {rt}::loader::Error>
    {{
"
        ),
    )?;
    let binding = if maps.is_empty() {
        "let object"
    } else {
        "let mut object"
    };
    emit(
        source,
        format_args!("        {binding} = plan.load()?;\n        Ok(Self {{\n"),
    )?;
    for MapField { field, take, .. } in maps {
        emit(source, format_args!("            {field}: {take},\n"))?;
    }
    emit(
        source,
        format_args!("            object_: object,\n        }})\n    }}\n}}\n\n"),
    )
}

fn attach(source: &mut String, rt: &str, programs: &[ProgramField<'_>]) -> Result<(), Error> {
    emit(
        source,
        format_args!(
            "/// Everything attached by [`Observer::attach`]. Dropping a field detaches it.\n\
             #[allow(dead_code)]\n#[derive(Debug)]\n\
             #[must_use = \"dropping the links detaches the programs\"]\npub struct Links {{\n"
        ),
    )?;
    for ProgramField {
        field,
        raw,
        attachment,
        ..
    } in programs
    {
        let ty = match attachment {
            Attachment::Hook(_) => format!("{rt}::program::Link"),
            Attachment::Usdt => format!("::std::vec::Vec<{rt}::program::Link>"),
            Attachment::Socket => "::std::net::UdpSocket".into(),
        };
        emit(
            source,
            format_args!("    /// Program {raw:?}.\n    pub {field}: {ty},\n\n"),
        )?;
    }
    emit(source, format_args!("}}\n\n"))?;

    let lifetime = targets(source, rt, programs)?;
    let (declaration, argument) = match lifetime {
        None => ("", ""),
        Some(false) => (", targets: Targets", ", targets"),
        Some(true) => (", targets: Targets<'_>", ", targets"),
    };
    emit(
        source,
        format_args!(
            r"#[allow(dead_code)]
impl Observer {{
    /// Verify all programs, then attach them in name order. If one fails,
    /// none stays attached. Drop the result to detach.
    ///
    /// Drop it before calling this again. Otherwise a second set runs beside
    /// the first and most kinds of program handle each event twice.
    pub fn attach(&mut self{declaration})
        -> ::core::result::Result<Links, {rt}::program::ProgramError>
    {{
        let links = Self::attach_(&mut self.object_{argument});

        // Links keep their programs. Releasing the rest permits another call.
        self.object_.unload();
        links
    }}

    fn attach_(object: &mut {rt}::loader::Object{declaration})
        -> ::core::result::Result<Links, {rt}::program::ProgramError>
    {{
"
        ),
    )?;
    for ProgramField {
        field,
        raw,
        attachment,
        ..
    } in programs
    {
        let program = format!(
            "object.program_mut({raw:?})\n            \
             .ok_or_else(|| {rt}::program::ProgramError::Missing({raw:?}.into()))?"
        );
        match attachment {
            Attachment::Hook(hook) => emit(
                source,
                format_args!("        {rt}::program::Hook::{hook}.load({program})?;\n"),
            ),
            Attachment::Usdt => emit(
                source,
                format_args!(
                    "        {rt}::program::Hook::Usdt(&targets.{field}.sites()[0]).load({program})?;\n"
                ),
            ),
            Attachment::Socket => emit(source, format_args!("        {program}.load_packet()?;\n")),
        }?;
    }
    emit(source, format_args!("        Ok(Links {{\n"))?;
    for ProgramField {
        field,
        raw,
        attachment,
        ..
    } in programs
    {
        let hook = match attachment {
            Attachment::Hook(hook) => format!("{rt}::program::Hook::{hook}"),
            Attachment::Usdt => format!("targets.{field}"),
            Attachment::Socket => format!("{rt}::program::UdpFilter(targets.{field})"),
        };
        emit(
            source,
            format_args!(
                "            {field}: {hook}.attach(object.program({raw:?})\n                \
                 .ok_or_else(|| {rt}::program::ProgramError::Missing({raw:?}.into()))?)?,\n"
            ),
        )?;
    }
    emit(source, format_args!("        }})\n    }}\n}}\n\n"))
}

/// Emit `Targets` if the host has to choose anything. Returns whether the
/// type borrows, or `None` without a type.
fn targets(
    source: &mut String,
    rt: &str,
    programs: &[ProgramField<'_>],
) -> Result<Option<bool>, Error> {
    let btf = programs.iter().any(|p| p.btf);
    if !btf && programs.iter().all(|p| p.target.is_none()) {
        return Ok(None);
    }
    let borrows = btf
        || programs
            .iter()
            .any(|p| p.target.is_some_and(|(ty, _)| ty.contains("'a")));
    let lifetime = if borrows { "<'a>" } else { "" };
    emit(
        source,
        format_args!(
            "/// Targets the object does not name.\n#[allow(dead_code)]\n\
             #[derive(Clone, Copy)]\npub struct Targets{lifetime} {{\n"
        ),
    )?;
    for ProgramField {
        field, raw, target, ..
    } in programs
    {
        if let Some((ty, what)) = target {
            let ty = ty.replace("api::", &format!("{rt}::"));
            emit(
                source,
                format_args!("    /// {what} For program {raw:?}.\n    pub {field}: {ty},\n\n"),
            )?;
        }
    }
    if btf {
        emit(
            source,
            format_args!(
                "    /// Type information of the running kernel.\n    pub btf: &'a {rt}::btf::Btf<'a>,\n\n"
            ),
        )?;
    }
    emit(source, format_args!("}}\n\n"))?;
    Ok(Some(borrows))
}
