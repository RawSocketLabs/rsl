//! Exercise source generation without running a compiler or a privileged
//! loader. The external starter suite also compiles the generated code.
#![cfg(feature = "bindings")]

#[path = "support/elf.rs"]
mod elf;

use elf::{fixture, instruction, section, symbol, words};
use object::write::Object;
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind};
use rsl_ebpf::bindings::{Error, Generator};
use rsl_ebpf::btf::Btf;
use rsl_ebpf::image::{self, Image};

#[test]
fn only_exposed_declarations_get_methods_and_the_runtime_path_is_explicit() {
    let bytes = fixture(1, 0, false, 1);
    let image = Image::parse(&bytes).unwrap();
    let generator = Generator::new("rsl::ebpf").unwrap();
    let code = generator.object(&image).unwrap();
    assert_eq!(code, generator.object(&image).unwrap());
    assert!(code.contains("fn set_sample<'a>"));
    assert!(code.contains("value: u64"));
    assert!(code.contains("fn take_config("));
    assert!(code.contains("::rsl::ebpf::loader::Array<[u8; 8]>"));
    assert_eq!(code.matches("fn take_").count(), 1);
    assert_eq!(code.matches("fn install_").count(), 2);
    assert!(code.contains("TracePoint { category, event }"));
    assert!(!code.contains("helper"));
    assert!(!code.contains("rsl_ebpf"));
}

#[test]
fn runtime_paths_allow_aliases_but_cannot_introduce_statements() {
    for invalid in [
        "",
        "_",
        "3app",
        "gen",
        "mod::x",
        "app::",
        "::lib",
        "r#type",
        "ü",
        "x;panic!()",
        "x/*",
    ] {
        assert!(
            matches!(Generator::new(invalid), Err(Error::Name(_))),
            "{invalid:?}"
        );
    }
    assert!(Generator::new("_my::runtime2").is_ok());
    assert!(matches!(
        Generator::new(&"x".repeat(256)),
        Err(Error::Limit(_))
    ));
}

#[test]
fn an_observer_sets_every_global_and_only_asks_for_missing_targets() {
    let bytes = fixture(1, 0, false, 1);
    let image = Image::parse(&bytes).unwrap();
    let code = Generator::new("rsl::ebpf")
        .unwrap()
        .observer(&image)
        .unwrap();
    assert!(code.contains("pub struct Config {\n    /// Global \"SAMPLE\". The program's own value is 0.\n    pub sample: u64,"));
    assert!(code.contains("self::globals::set_sample(&mut globals, config.sample)"));
    assert!(code.contains("pub config: ::rsl::ebpf::loader::Array<[u8; 8]>"));

    // The fixture's section is tp/test/event.
    assert!(code.contains("TracePoint { category: \"test\", event: \"event\" }"));
    assert!(code.contains("pub fn attach(&mut self)"));
    assert!(!code.contains("Targets"));
    assert!(!code.contains("rsl_ebpf"));

    let code = observe("usdt", &["type", "32-bit"]).unwrap();
    assert!(code.contains("pub fn prepare()"));
    assert!(!code.contains("Config"));
    assert!(code.contains("pub type_: &'a ::rsl_ebpf::program::Usdt<'a>"));
    assert!(code.contains("pub _32_bit: ::std::vec::Vec<::rsl_ebpf::program::Link>"));
}

#[test]
fn the_default_configuration_is_the_one_in_the_object() {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let bytes = [
        &7u32.to_ne_bytes()[..],
        &100u32.to_ne_bytes(),
        &(3u64 << 40).to_ne_bytes(),
    ]
    .concat();
    let data = section(&mut file, ".rodata", SectionKind::ReadOnlyData, &bytes);
    for (name, at, size) in [("LIMIT", 4, 4), ("OWNER", 8, 8)] {
        symbol(&mut file, data, name, SymbolKind::Data, at, size);
    }
    let bytes = file.write().unwrap();
    let code = Generator::default()
        .observer(&Image::parse(&bytes).unwrap())
        .unwrap();
    assert!(code.contains("limit: 100,"));
    assert!(code.contains("owner: 3298534883328,"));
}

#[test]
fn each_family_is_verified_and_attached_with_its_own_hook() {
    for (section, hook) in [
        (
            "tracepoint/a/b",
            "TracePoint { category: \"a\", event: \"b\" }",
        ),
        ("raw_tp/f", "RawTracePoint(\"f\")"),
        ("tp_btf/f", "BtfTracePoint(\"f\", targets.btf)"),
        ("fentry/f", "Function(\"f\", targets.btf)"),
        ("fexit/f", "Function(\"f\", targets.btf)"),
        ("kprobe/f", "KProbe(\"f\")"),
        ("kretprobe/f", "KProbe(\"f\")"),
        ("uprobe", "UProbe(targets.run)"),
        ("uretprobe", "UProbe(targets.run)"),
        ("perf_event", "PerfEvent(targets.run)"),
        ("xdp", "Xdp(targets.run.0, targets.run.1)"),
        ("tcx/ingress", "Tcx(targets.run)"),
        ("tcx/egress", "Tcx(targets.run)"),
        ("cgroup_skb/ingress", "Cgroup(targets.run)"),
        ("cgroup_skb/egress", "Cgroup(targets.run)"),
        ("fmod_ret.s/f", "Function(\"f\", targets.btf)"),
        ("kprobe.multi/f", "KProbes(&[\"f\"])"),
        ("kprobe.multi", "KProbes(targets.run)"),
        ("fentry.multi/f", "Functions(&[\"f\"], targets.btf)"),
        ("lsm.s/f", "Lsm(\"f\", targets.btf)"),
        ("lsm_cgroup/f", "LsmCgroup(\"f\", targets.btf, targets.run)"),
        ("iter/task", "Iterator(\"task\", targets.btf)"),
        (
            "freplace/f",
            "BpfFunction { function: \"f\", program: targets.run }",
        ),
        (
            "freplace",
            "BpfFunction { function: targets.run.0, program: targets.run.1 }",
        ),
        ("netkit/peer", "Netkit(targets.run)"),
        ("cgroup/bind4", "Cgroup(targets.run)"),
        ("sk_lookup", "Namespace(targets.run)"),
        ("sk_msg", "SocketMap(targets.run)"),
        ("netfilter", "Netfilter(targets.run)"),
    ] {
        let code = observe(section, &["run"]).unwrap();
        let hook = format!("::rsl_ebpf::program::Hook::{hook}");
        assert!(
            code.contains(&format!("{hook}.load(object.program_mut(\"run\")")),
            "{section}"
        );
        assert!(
            code.contains(&format!("run: {hook}.attach(object.program(\"run\")")),
            "{section}"
        );

        // Without this a second attach reports a program as already loaded.
        assert!(code.contains("self.object_.unload();"));
    }

    let code = observe("usdt", &["run"]).unwrap();
    assert!(code.contains("Hook::Usdt(&targets.run.sites()[0]).load(object.program_mut(\"run\")"));
    assert!(code.contains("run: targets.run.attach(object.program(\"run\")"));
    let code = observe("socket", &["run"]).unwrap();
    assert!(code.contains(".load()?;"));
    assert!(code.contains("UdpFilter(targets.run).attach(object.program(\"run\")"));
}

#[test]
fn a_program_without_a_link_is_verified_and_handed_over() {
    for section in ["syscall", "xdp/devmap", "sk_reuseport", "tc", "lirc_mode2"] {
        let code = observe(section, &["run"]).unwrap();
        assert!(code.contains("pub run: ::rsl_ebpf::program::ProgramFd,"));
        assert!(code.contains(".fd()?.try_clone()?,"), "{section}");
        assert!(!code.contains("Targets"), "{section}");
        let bytes = programs(section, &["run"]);
        let single = Generator::default().object(&Image::parse(&bytes).unwrap());
        assert!(single.unwrap().contains("fn load_run("), "{section}");
    }
}

#[test]
fn only_a_complete_kernel_target_in_the_section_is_used() {
    for section in ["kprobe/do_nanosleep", "raw_tp/sys_enter", "tracepoint/a/b"] {
        assert!(
            !observe(section, &["run"]).unwrap().contains("Targets"),
            "{section}"
        );
    }
    for section in [
        "kprobe",
        "kprobe/do_nanosleep+0x4",
        "tracepoint/sched",
        "tracepoint/a/b/c",
        "uprobe/main",
        "tcx/ingress",
        "xdp",
    ] {
        let code = observe(section, &["run"]).unwrap();
        assert!(code.contains("targets: Targets"), "{section}");
        assert!(code.contains("targets.run"), "{section}");
    }

    // The target is known but its type information belongs to the host.
    let code = observe("fentry/do_nanosleep", &["run"]).unwrap();
    assert!(code.contains("Function(\"do_nanosleep\", targets.btf)"));
    assert!(!code.contains("pub run: &'a str"));
    assert!(matches!(
        observe("fentry/x", &["btf"]),
        Err(Error::Collision(_))
    ));
    assert!(matches!(
        observe("struct_ops", &["run"]),
        Err(Error::Program(name)) if name == "run"
    ));
}

#[test]
fn event_types_need_a_ring_and_a_plain_path() {
    let bytes = fixture(1, 0, false, 1);
    let image = Image::parse(&bytes).unwrap();
    for ring in ["CONFIG", "ABSENT"] {
        let generator = Generator::default().event(ring, "crate::Event").unwrap();
        assert!(matches!(generator.observer(&image), Err(Error::Ring(name)) if name == ring));
    }
    for valid in [
        "Event",
        "crate::event::Event",
        "self::Event",
        "super::super::Event",
        "u64",
        "[u8]",
    ] {
        assert!(Generator::default().event("A", valid).is_ok(), "{valid}");
    }
    for invalid in [
        "",
        "crate",
        "super::crate::X",
        "crate::super::X",
        "a::self::X",
        "::x::X",
        "X<u8>",
        "[u16]",
        "X; fn",
    ] {
        assert!(
            matches!(
                Generator::default().event("A", invalid),
                Err(Error::Name(_))
            ),
            "{invalid:?}"
        );
    }
    let twice = Generator::default()
        .event("A", "X")
        .unwrap()
        .event("A", "Y");
    assert!(matches!(twice, Err(Error::Collision(_))));
}

fn observe(section: &str, names: &[&str]) -> Result<String, Error> {
    Generator::default().observer(&Image::parse(&programs(section, names))?)
}

fn generate(names: &[&str]) -> Result<String, Error> {
    Generator::default().object(&Image::parse(&programs("usdt", names))?)
}

/// An object whose section holds one empty program per name.
fn programs(name: &str, names: &[&str]) -> Vec<u8> {
    with_structures(name, names, &[])
}

/// The same with structures of kernel callbacks: symbol and record.
fn with_structures(name: &str, names: &[&str], structures: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let instructions = instruction(0x95, 0, 0).repeat(names.len());
    let text = section(&mut file, name, SectionKind::Text, &instructions);
    for (index, name) in names.iter().enumerate() {
        symbol(
            &mut file,
            text,
            name,
            SymbolKind::Text,
            u64::try_from(index).unwrap() * 8,
            8,
        );
    }
    if !structures.is_empty() {
        let records: Vec<u8> = structures.iter().flat_map(|s| s.1).copied().collect();
        let kind = SectionKind::ReadOnlyData;
        let data = section(&mut file, ".struct_ops.rsl", kind, &records);
        let mut at = 0;
        for (name, record) in structures {
            let size = record.len() as u64;
            symbol(&mut file, data, name, SymbolKind::Data, at, size);
            at += size;
        }
    }
    file.write().unwrap()
}

#[test]
fn a_structure_attaches_its_functions_together() {
    let record = b"\x03ops\x01\x03run\x05start".as_slice();
    let bytes = with_structures("struct_ops", &["start"], &[("FIRST", record)]);
    let image = Image::parse(&bytes).unwrap();
    let source = Generator::default().observer(&image).unwrap();
    assert!(source.contains("object.struct_ops(\"FIRST\", targets.btf)?"));
    assert!(source.contains("first: structure_0.attach()?"));
    assert!(!source.contains("start"));
    let source = Generator::default().object(&image).unwrap();
    assert!(source.contains("fn install_first("));
    assert!(!source.contains("install_start"));

    // A function that is absent, or that is no callback.
    for section in ["struct_ops", "syscall"] {
        let name = if section == "syscall" {
            "start"
        } else {
            "stop"
        };
        let bytes = with_structures(section, &[name], &[("FIRST", record)]);
        assert!(matches!(
            Image::parse(&bytes).unwrap().inventory(),
            Err(image::Error::Unsupported(text)) if text.contains("start")
        ));
    }

    // Generated code repeats the name of the kernel's structure.
    let kind = b"\x09ops`\nfn x\x01\x03run\x05start".as_slice();
    let bytes = with_structures("struct_ops", &["start"], &[("FIRST", kind)]);
    assert!(matches!(
        Image::parse(&bytes).unwrap().inventory(),
        Err(image::Error::Invalid("kind of a structure of callbacks"))
    ));
}

#[test]
fn records_that_overlap_are_refused_before_they_are_read() {
    let record = b"\x03ops\x03\x01a\x05\0\x03ops";
    let same = "duplicate address of a map, function, table or record";
    let overlap = "overlapping maps, functions or structures";
    for (name, start, refused) in [
        (".struct_ops.rsl", 0, same),
        (".struct_ops.rsl", 9, overlap),
        ("maps.fields", 0, same),
        ("maps.fields", 9, overlap),
    ] {
        let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        let kind = SectionKind::ReadOnlyData;
        let data = section(&mut file, name, kind, record);
        let size = record.len() as u64;
        symbol(&mut file, data, "FIRST", SymbolKind::Data, 0, size);
        symbol(&mut file, data, "SECOND", SymbolKind::Data, start, 4);
        let bytes = file.write().unwrap();
        assert!(matches!(
            Image::parse(&bytes).unwrap().inventory(),
            Err(image::Error::Invalid(reason)) if reason == refused
        ));
    }
}

#[test]
fn symbols_are_literal_data_and_normalization_never_silently_merges_names() {
    let source = generate(&["a\"\n\\end", "gen", "32-bit"]).unwrap();
    assert!(source.contains("fn install_a_end("));
    assert!(source.contains("sites.install(object, \"a\\\"\\n\\\\end\")"));
    assert!(source.contains("fn install_gen("));
    assert!(source.contains("fn install_32_bit("));
    assert!(matches!(generate(&["A__b", "a-b"]), Err(Error::Collision(name)) if name=="a_b"));
    assert!(matches!(generate(&["..."]), Err(Error::Name(_))));
    assert!(matches!(
        generate(&[&"x".repeat(256)]),
        Err(Error::Limit(_))
    ));
}

#[test]
fn map_accessors_keep_exact_widths_and_avoid_large_stack_allocations() {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let declarations = [
        ("keyed", [1, 3, 5, 16, 0], "HashMap<[u8; 3], [u8; 5]>"),
        ("recent", [9, 16, 4, 8, 0], "HashMap<[u8; 16], [u8; 4]>"),
        ("dispatch", [3, 4, 4, 8, 0], "ProgramTable"),
        ("counts", [6, 4, 8, 5, 8], "PerCpuCounters"),
        ("frames", [7, 4, 256, 256, 0], "StackTraces"),
        ("events", [27, 0, 0, 4096, 0], "RingMap"),
        ("history", [27, 0, 0, 4096, 1 << 19], "MapData"),
        ("requests", [31, 0, 0, 4096, 0], "UserRingMap"),
        ("large", [2, 4, 4097, 4, 0], "MapData"),
        ("samples", [4, 4, 4, 0, 0], "PerfArray"),
        ("split", [5, 4, 4, 64, 0], "PerCpuHashMap<[u8; 4], [u8; 4]>"),
        ("parts", [6, 4, 12, 5, 0], "PerCpuArray<[u8; 12]>"),
        ("groups", [8, 4, 4, 5, 0], "Descriptors<u32>"),
        ("shards", [13, 6, 4, 5, 0], "Descriptors<[u8; 6]>"),
        ("ports", [14, 4, 8, 5, 0], "DeviceMap"),
        ("cpus", [16, 4, 8, 5, 0], "CpuMap"),
        ("queue", [22, 0, 8, 5, 0], "Queue<[u8; 8]>"),
        ("owned", [29, 4, 8, 0, 1], "Storage<[u8; 8]>"),
        ("seen", [30, 0, 8, 5, 0], "BloomFilter<[u8; 8]>"),
        ("heap", [33, 0, 0, 5, 1024], "MapData"),
    ];
    let contents: Vec<_> = declarations
        .iter()
        .flat_map(|(_, layout, _)| words(layout))
        .collect();
    let maps = section(&mut file, "maps", SectionKind::Data, &contents);
    for (i, (name, _, _)) in declarations.iter().enumerate() {
        symbol(
            &mut file,
            maps,
            name,
            SymbolKind::Data,
            u64::try_from(i).unwrap() * 20,
            20,
        );
    }
    let bytes = file.write().unwrap();
    let image = Image::parse(&bytes).unwrap();
    let typed = Generator::default()
        .event("events", "crate::Event")
        .unwrap()
        .event("requests", "[u8]")
        .unwrap()
        .event("heap", "crate::Root")
        .unwrap()
        .event("history", "crate::Event")
        .unwrap();
    let observer = typed.observer(&image).unwrap();
    assert!(observer.contains("pub requests: ::rsl_ebpf::loader::Sender<[u8]>,"));
    assert!(observer.contains("requests: object.sender(\"requests\")?,"));
    assert!(observer.contains("pub heap: ::rsl_ebpf::loader::Arena<crate::Root>,"));
    assert!(observer.contains("heap: ::rsl_ebpf::loader::take(&mut object, \"heap\")?,"));
    assert!(observer.contains("pub history: ::rsl_ebpf::loader::Recent<crate::Event>,"));
    assert!(observer.contains("history: object.recent(\"history\")?,"));
    assert!(observer.contains("pub events: ::rsl_ebpf::loader::Events<crate::Event>,"));
    assert!(observer.contains("events: object.events(\"events\")?,"));
    assert!(observer.contains("pub large: ::rsl_ebpf::loader::MapData,"));

    // A data-only object has nothing to attach.
    assert!(!observer.contains("fn attach"));
    let code = typed.object(&image).unwrap();
    for (name, _, ty) in declarations {
        let function = code
            .split_once(&format!("fn take_{name}"))
            .unwrap()
            .1
            .split("pub fn")
            .next()
            .unwrap();
        assert!(function.contains(&format!("loader::{ty},")));
        assert!(function.contains(&format!("object.check_map({name:?},")));
    }
}

fn layouts() -> Vec<u8> {
    let names = b"\0int\0task\0pid\0inner\0sub\0bits\0state\0";
    let mut types = words(&[1, 1 << 24, 4, 1 << 24 | 32]);
    types.extend(words(&[14, 4 << 24 | 1, 4, 10, 1, 0]));
    types.extend(words(&[29, 6 << 24 | 1, 4, 10, 1]));
    types.extend(words(&[
        5,
        1 << 31 | 4 << 24 | 3,
        12,
        20,
        2,
        0,
        24,
        1,
        3 << 24 | 32,
        29,
        3,
        64,
    ]));
    let size = u32::try_from(types.len()).unwrap();
    let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    bytes.extend(words(&[
        24,
        0,
        size,
        size,
        u32::try_from(names.len()).unwrap(),
    ]));
    bytes.extend(types);
    bytes.extend(names);
    bytes
}

#[test]
fn fields_recheck_each_scalar_and_never_embed_the_reference_offset() {
    let bytes = layouts();
    let btf = Btf::parse(&bytes).unwrap();
    let fields = |paths: &[&str]| Generator::default().fields(&btf, "task", paths);
    let source = fields(&["sub.pid", "state"]).unwrap();
    assert!(source.contains("pub field_sub_pid: ::rsl_ebpf::btf::Field<i32>"));
    assert!(source.contains("owner.member(\"sub\")?.member(\"pid\")?.integer::<i32>()?"));
    assert!(source.contains("owner.member(\"state\")?.enum_repr::<u32>()?"));
    assert_eq!(source.matches("unique_struct(").count(), 1);
    assert!(matches!(fields(&["sub"]), Err(Error::Field(_))));
    assert!(matches!(fields(&["bits"]), Err(Error::Field(_))));
    assert!(matches!(
        fields(&["state", "state"]),
        Err(Error::Collision(_))
    ));
    assert!(matches!(fields(&["missing"]), Err(Error::Btf(_))));
    assert!(matches!(fields(&["sub..pid"]), Err(Error::Name(_))));
    assert!(matches!(fields(&["state"; 257]), Err(Error::Limit(_))));
    assert!(matches!(fields(&[]), Err(Error::Limit(_))));
}

#[cfg(feature = "build")]
#[test]
fn published_source_is_relocatable_and_a_failed_generation_preserves_it() {
    use std::fs;

    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("first-program");
    let generator = Generator::default();
    fs::write(&file, fixture(1, 0, false, 1)).unwrap();
    let path = rsl_ebpf::build::bindings(&file, &generator).unwrap();
    assert_eq!(path, file.with_extension("rs"));
    let source = fs::read_to_string(&path).unwrap();
    assert!(source.contains("include_bytes!(\"first-program\")"));
    assert!(!source.contains(out.path().to_str().unwrap()));
    fs::write(&file, b"invalid").unwrap();
    assert!(rsl_ebpf::build::bindings(&file, &generator).is_err());
    assert!(rsl_ebpf::build::bindings(&path, &generator).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), source);
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 2);
}
