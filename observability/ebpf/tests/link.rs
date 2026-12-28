//! Hand-authored bytecode and independent ELF writer. No compiler, kernel,
//! external fixture, or installed BPF headers are needed.
#![cfg(feature = "elf")]

#[path = "support/elf.rs"]
mod elf;
#[path = "link/externals.rs"]
mod externals;
#[path = "link/jumps.rs"]
mod jumps;
#[path = "link/kernel.rs"]
mod kernel;
#[path = "link/relocations.rs"]
mod relocations;
#[cfg(feature = "loader")]
#[path = "link/signing.rs"]
mod signing;
use elf::{fixture, instruction, section, words};
use object::write::Object;
use object::{Architecture, BinaryFormat, Endianness, SectionKind};
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image, MapSection, ProgramSection};

#[test]
fn section_families_and_aliases_are_distinct_from_the_entry_symbol() {
    use ProgramSection::{
        BtfTracePoint, FEntry, FExit, KProbe, KRetProbe, RawTracePoint, TracePoint, UProbe,
        URetProbe, Usdt,
    };

    // The symbol deliberately disagrees with every section suffix. The
    // loader's caller chooses the actual target when installing the hook.
    fn entry(name: &str) -> Vec<u8> {
        let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
        let text = section(&mut file, name, SectionKind::Text, &instruction(0x95, 0, 0));
        elf::symbol(&mut file, text, "observe", object::SymbolKind::Text, 0, 8);
        file.write().unwrap()
    }

    for (section, expected) in [
        ("tracepoint/syscalls/sys_enter_getpid", TracePoint),
        ("tp/syscalls/sys_enter_getpid", TracePoint),
        ("raw_tracepoint/sys_enter", RawTracePoint),
        ("raw_tp/sys_enter", RawTracePoint),
        ("tp_btf/sys_enter", BtfTracePoint),
        ("kprobe", KProbe),
        ("kretprobe", KRetProbe),
        ("uprobe", UProbe),
        ("uretprobe/bin:work", URetProbe),
        ("usdt/bin:provider:event", Usdt),
        ("perf_event", ProgramSection::PerfEvent),
        ("fentry", FEntry),
        ("fexit", FExit),
        ("socket", ProgramSection::SocketFilter),
        ("xdp", ProgramSection::Xdp),
        ("tcx/ingress", ProgramSection::TcxIngress),
        ("tcx/egress", ProgramSection::TcxEgress),
        ("cgroup_skb/ingress", ProgramSection::CgroupIngress),
        ("cgroup_skb/egress", ProgramSection::CgroupEgress),
    ] {
        let bytes = entry(section);
        let image = Image::parse(&bytes).unwrap();
        let plan = image.bind(&Globals::default()).unwrap();
        assert_eq!(
            plan.inventory().programs["observe"],
            expected.into(),
            "{section}"
        );
        assert_eq!(
            plan.programs().next().unwrap().1.entry,
            expected.into(),
            "{section}"
        );
    }

    for section in [
        "tp_btf_extra",
        "perf_event_extra",
        "kprobe.s/func",
        "xdp/other",
        "socket/extra",
        "tcx",
        "tcx/egress/extra",
        "cgroup_skb",
        "cgroup_skb/receive",
    ] {
        let bytes = entry(section);
        let image = Image::parse(&bytes).unwrap();
        assert!(
            matches!(image.inventory(), Err(Error::Unsupported(_))),
            "{section}"
        );
        assert!(
            matches!(image.bind(&Globals::default()), Err(Error::Unsupported(_))),
            "{section}"
        );
    }
}

#[test]
fn each_entry_links_only_reachable_code_once_and_keeps_maps_symbolic() {
    let bytes = fixture(1, 0, false, 1);
    let image = Image::parse(&bytes).unwrap();
    let inventory = image.inventory().unwrap();
    assert_eq!(inventory.programs.len(), 2);
    assert_eq!(
        inventory.programs["first"],
        ProgramSection::TracePoint.into()
    );
    assert_eq!(inventory.maps["CONFIG"].section, MapSection::Maps);
    let mut globals = Globals::default();
    globals.set("SAMPLE", 42u64).unwrap();
    let mut bound = image.bind(&globals).unwrap();
    assert_eq!(bound.source(), bytes);
    assert_eq!(bound.license().unwrap().to_bytes(), b"GPL");
    assert_eq!(
        &bound.initial_value(".rodata").unwrap()[8..],
        42u64.to_ne_bytes()
    );
    assert!(bound.map_max_entries("absent", 2).is_err());
    assert!(bound.map_max_entries(".rodata", 2).is_err());
    bound.map_max_entries("CONFIG", 5).unwrap();
    assert_eq!(bound.inventory().maps["CONFIG"].layout.max_entries, 5);
    assert_eq!(inventory.maps["CONFIG"].layout.max_entries, 32);
    let mut entries = bound.programs();
    let (name, first) = entries.next().unwrap();
    assert_eq!(name, "first");
    let code = first.instructions();
    assert_eq!(code.len(), 12 * 8);
    assert_eq!(
        first.map_relocations().collect::<Vec<_>>(),
        [(0, "CONFIG"), (6, ".rodata")]
    );
    assert_eq!(&code[0..8], &instruction(0x18, 1, 0));
    assert_eq!(&code[16..24], &instruction(0x85, 1, 3));
    assert_eq!(&code[24..32], &instruction(0x18, 4, 2));
    assert_eq!(&code[48..56], &instruction(0x18, 2, 0));
    assert_eq!(&code[60..64], &8u32.to_ne_bytes());
    assert_eq!(&code[64..72], &instruction(0x85, 1, 1));
    let (name, second) = entries.next().unwrap();
    assert_eq!(name, "second");
    assert_eq!(second.instructions().len(), 16);
    assert_eq!(second.map_relocations().len(), 0);
    assert_eq!(
        image
            .bind(&Globals::default())
            .unwrap()
            .initial_value(".rodata")
            .unwrap(),
        [0; 16]
    );
}

#[test]
fn invalid_relocation_sites_and_unresolved_calls_are_not_silently_skipped() {
    for (kind, offset, duplicate, call) in [
        (1, 0, true, 1),
        (1, 1, false, 1),
        (1, 8, false, 1),
        (1, 64, false, 1),
        (10, 0, false, 1),
        (7, 0, false, 1),
        (1, 0, false, 0),
        (1, 0, false, i32::MAX),
    ] {
        let bytes = fixture(kind, offset, duplicate, call);
        let image = Image::parse(&bytes).unwrap();
        assert!(
            image.bind(&Globals::default()).is_err(),
            "{kind} {offset} {duplicate} {call}"
        );
    }
}

fn prototypes(core_len: u32) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let mut types = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    types.extend(words(&[
        24,
        0,
        40,
        40,
        1,
        0,
        (13 << 24) | 2,
        0,
        0,
        2,
        0,
        0,
        0,
        2 << 24,
        0,
    ]));
    types.push(0);
    section(&mut file, ".BTF", SectionKind::ReadOnlyData, &types);
    let mut ext = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    ext.extend(words(&[32, 0, 0, 0, 0, 0, core_len]));
    section(&mut file, ".BTF.ext", SectionKind::ReadOnlyData, &ext);
    file.write().unwrap()
}

#[test]
fn kernel_btf_names_only_real_parameters_and_preserves_the_source() {
    let bytes = prototypes(0);
    let image = Image::parse(&bytes).unwrap();
    let bound = image.bind(&Globals::default()).unwrap();
    let kernel = Btf::parse(bound.btf_bytes().unwrap()).unwrap();
    let params = kernel.parameters().collect::<Vec<_>>();
    assert_eq!(
        kernel.identifier_at(params[0].name_offset).unwrap(),
        b"arg0"
    );
    assert_eq!((params[1].name_offset, params[1].type_id), (0, 0));
    assert!(
        image
            .btf()
            .unwrap()
            .unwrap()
            .parameters()
            .all(|p| p.name_offset == 0)
    );
}

#[test]
fn rust_tags_become_anonymous_without_changing_shared_strings_or_the_original() {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let names = b"\0HashMap<8, 8>\0_Entry2\0";
    let union_name = u32::try_from(names.len() - b"_Entry2\0".len()).unwrap();
    let mut types = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    types.extend(words(&[24, 0, 24, 24, u32::try_from(names.len()).unwrap()]));
    types.extend(words(&[1, 4 << 24, 8, union_name, 5 << 24, 8]));
    types.extend(names);
    section(&mut file, ".BTF", SectionKind::ReadOnlyData, &types);
    let bytes = file.write().unwrap();
    let image = Image::parse(&bytes).unwrap();
    let plan = image.bind(&Globals::default()).unwrap();
    let copy = Btf::parse(plan.btf_bytes().unwrap()).unwrap();
    let tags = copy
        .aggregates()
        .map(rsl_ebpf::btf::Aggregate::name_offset)
        .collect::<Vec<_>>();
    assert_eq!(tags, [0, union_name]);
    assert_eq!(copy.identifier_at(1).unwrap(), b"HashMap<8, 8>");
    assert_eq!(
        image
            .btf()
            .unwrap()
            .unwrap()
            .aggregates()
            .next()
            .unwrap()
            .name_offset(),
        1
    );
}

#[test]
fn names_of_generic_functions_become_c_identifiers() {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let names = b"\0turn<{closure#0}>\0plain\0";
    let unchanged = u32::try_from(names.len() - b"plain\0".len()).unwrap();
    let mut types = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    types.extend(words(&[24, 0, 36, 36, u32::try_from(names.len()).unwrap()]));
    types.extend(words(&[0, 13 << 24, 0]));
    types.extend(words(&[1, 12 << 24, 1, unchanged, 12 << 24, 1]));
    types.extend(names);
    section(&mut file, ".BTF", SectionKind::ReadOnlyData, &types);
    let bytes = file.write().unwrap();
    let image = Image::parse(&bytes).unwrap();
    let plan = image.bind(&Globals::default()).unwrap();
    let copy = Btf::parse(plan.btf_bytes().unwrap()).unwrap();
    assert!(copy.function_id("_turn__closure_0__").is_ok());
    assert!(copy.function_id("plain").is_ok());
    assert!(copy.function_id("turn<{closure#0}>").is_err());
}

#[test]
fn core_relocations_require_explicit_target_btf() {
    let bytes = prototypes(4);
    let image = Image::parse(&bytes).unwrap();
    assert!(
        matches!(image.bind(&Globals::default()),Err(Error::Unsupported(kind)) if kind.contains("CO-RE"))
    );
}

#[test]
fn an_embedded_object_does_not_require_an_aligned_wrapper() {
    let data = fixture(1, 0, false, 1);
    let mut storage = vec![0; data.len() + 8];
    let start = (0..8)
        .find(|&i| storage[i..].as_ptr().align_offset(8) != 0)
        .unwrap();
    let bytes = &mut storage[start..start + data.len()];
    bytes.copy_from_slice(&data);
    let checked = Image::parse(bytes)
        .unwrap()
        .bind(&Globals::default())
        .unwrap();
    assert_eq!(checked.programs().len(), 2);
}

fn typed_map(last: &str, symbol: Option<u64>) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let maps = section(&mut file, ".maps", SectionKind::Data, &[0; 40]);
    if let Some(size) = symbol {
        elf::symbol(&mut file, maps, "VALUES", object::SymbolKind::Data, 8, size);
    }
    let mut strings = vec![0];
    let mut name = |s: &str| {
        let pos = u32::try_from(strings.len()).unwrap();
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        pos
    };
    let mut types = Vec::new();
    // IDs 1 and 2 are ordinary integers. IDs 3 and 4 point to them.
    types.extend(words(&[name("u32"), 1 << 24, 4, 32]));
    types.extend(words(&[name("u64"), 1 << 24, 8, 64]));
    types.extend(words(&[0, 2 << 24, 1, 0, 2 << 24, 2]));
    // IDs 6 and 8 point to arrays of length 2 and 16 respectively.
    for (count, array) in [(2, 5), (16, 7)] {
        types.extend(words(&[0, 3 << 24, 0, 1, 1, count, 0, 2 << 24, array]));
    }
    types.extend(words(&[0, (4 << 24) | 4, 32]));
    for (field, id, bit) in [
        ("type", 6, 0),
        ("key", 3, 64),
        ("value", 4, 128),
        (last, if last == "values" { 14 } else { 8 }, 192),
    ] {
        types.extend(words(&[name(field), id, bit]));
    }
    types.extend(words(&[name("VALUES"), 14 << 24, 9, 1]));
    // LLVM has left both the section size and variable offset at zero.
    types.extend(words(&[name(".maps"), (15 << 24) | 1, 0, 10, 0, 32]));
    // IDs 12 to 14 are an inner map and an empty array of pointers to it.
    types.extend(words(&[0, (4 << 24) | 5, 40]));
    for (field, id, bit) in [
        ("type", 6, 0),
        ("key", 4, 64),
        ("value", 3, 128),
        ("map_extra", 8, 192),
        ("numa_node", 6, 256),
    ] {
        types.extend(words(&[name(field), id, bit]));
    }
    types.extend(words(&[0, 2 << 24, 12, 0, 3 << 24, 0, 13, 1, 0]));
    let len = u32::try_from(types.len()).unwrap();
    let mut raw = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    raw.extend(words(&[
        24,
        0,
        len,
        len,
        u32::try_from(strings.len()).unwrap(),
    ]));
    raw.extend(types);
    raw.extend(strings);
    section(&mut file, ".BTF", SectionKind::ReadOnlyData, &raw);
    file.write().unwrap()
}

#[test]
fn typed_maps_keep_ids_and_relocate_the_datasec_offset_only_in_the_plan() {
    let bytes = typed_map("max_entries", Some(32));
    let image = Image::parse(&bytes).unwrap();
    let plan = image.bind(&Globals::default()).unwrap();
    let map = plan.inventory().maps["VALUES"];
    assert_eq!(map.section, MapSection::BtfMaps);
    assert_eq!(map.types, [1, 2]);
    assert_eq!(
        map.layout,
        rsl_ebpf::maps::Layout {
            kind: 2,
            key_size: 4,
            value_size: 8,
            max_entries: 16,
            flags: 0,
        }
    );
    let offset = |btf: &Btf<'_>| {
        btf.variables_in(".maps")
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .offset
    };
    assert_eq!(offset(&image.btf().unwrap().unwrap()), 0);
    assert_eq!(offset(&Btf::parse(plan.btf_bytes().unwrap()).unwrap()), 8);
}

#[test]
fn typed_maps_carry_a_parameter_and_the_shape_of_inner_maps() {
    let map = |field| {
        let bytes = typed_map(field, Some(32));
        Image::parse(&bytes).unwrap().inventory().unwrap().maps["VALUES"]
    };
    assert_eq!((map("map_extra").extra, map("map_extra").inner), (16, None));
    assert_eq!(
        (map("numa_node").numa_node, map("numa_node").extra),
        (16, 0)
    );
    let inner = map("values").inner.unwrap();
    assert_eq!((inner.extra, inner.numa_node), (16, 2));
    assert_eq!(
        inner.layout,
        rsl_ebpf::maps::Layout {
            kind: 2,
            key_size: 8,
            value_size: 4,
            max_entries: 0,
            flags: 0,
        }
    );
}

#[test]
fn typed_maps_must_agree_with_their_symbols_and_have_unique_known_fields() {
    for (field, width) in [
        ("max_entries", None),
        ("max_entries", Some(24)),
        ("key_size", Some(32)),
        ("pinning", Some(32)),
        ("unknown", Some(32)),
    ] {
        let bytes = typed_map(field, width);
        let image = Image::parse(&bytes).unwrap();
        assert!(image.inventory().is_err(), "{field} {width:?}");
        assert!(
            image.bind(&Globals::default()).is_err(),
            "{field} {width:?}"
        );
    }
}
