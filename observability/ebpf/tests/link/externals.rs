//! Functions and variables of the kernel as a C object declares them, with
//! their types in a list that no section of the file has.

use super::elf::{instruction, reference, section, symbol, words};
use super::kernel::{ADDRESS, FUNCTION, Types, compose, decoded, kernel};
use object::write::Object;
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind};
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image, Program};

/// Declarations in C: `grab` as the kernel has it and with a parameter, a
/// function and a variable that no kernel has, and its variable `queues`.
fn declarations() -> Types {
    const EXTERN: u32 = 2;
    let mut types = Types::new();
    types.add("int", 1, 0, 4, &[1 << 24 | 32]);
    types.add("", 13, 0, 0, &[]);
    let value = types.name("value");
    types.add("", 13, 1, 0, &[value, 1]);
    types.add("grab___right", 12, EXTERN, 2, &[]);
    types.add("grab___wrong", 12, EXTERN, 3, &[]);
    types.add("gone", 12, EXTERN, 2, &[]);
    types.add("queues", 14, 0, 1, &[EXTERN]);
    types.add("lost", 14, 0, 1, &[EXTERN]);
    let list: Vec<_> = (4..9).flat_map(|id| [id, 0, 0]).collect();
    types.add(".ksyms", 15, 5, 0, &list);
    types.add("late", 8, 0, 1, &[]);
    types
}

/// One external symbol: its name, whether it is weak, and its use.
type External<'a> = (&'a str, bool, (u8, u32));

fn bind<T>(externals: &[External<'_>], check: impl Fn(&Program, Btf<'_>) -> T) -> Result<T, Error> {
    let raw = kernel().bytes();
    let bytes = compose(&[], &declarations().bytes(), externals);
    let image = Image::parse(&bytes)?;
    let plan = image.bind_for(&Globals::default(), &Btf::parse(&raw)?)?;
    let (_, program) = plan.programs().next().unwrap();
    Ok(check(program, Btf::parse(plan.btf_bytes().unwrap())?))
}

#[test]
fn weak_externals_may_be_absent_and_a_suffix_asks_for_the_same_signature() {
    let externals = [
        ("grab___right", true, FUNCTION),
        ("grab___right", true, ADDRESS),
        ("grab___wrong", true, ADDRESS),
        ("gone", true, ADDRESS),
        ("queues", true, ADDRESS),
        ("lost", true, ADDRESS),
        ("gone", true, FUNCTION),
        ("grab___wrong", true, FUNCTION),
    ];
    let code = bind(&externals, |program, _| {
        [0, 1, 3, 5, 7, 9, 11, 12].map(|at| decoded(program, at))
    });
    let code = code.unwrap();
    let null = (0x18, 0, 0, 0);
    let present = [
        (0x85, 2, 0, 12),
        (0x18, 3, 0, 12),
        null,
        null,
        (0x18, 3, 0, 13),
        null,
    ];
    assert_eq!(code[..6], present);

    // The kernel refuses these calls, unless it sees that none can happen.
    for call in &code[6..] {
        assert_eq!((call.0, call.1), (0x85, 0));
        assert!(call.3 > 1 << 20, "{call:?}");
    }
}

#[test]
fn a_suffix_can_belong_to_the_name_that_the_kernel_uses() {
    let mut kernel = kernel();
    let raw = kernel.bytes();
    let types = declarations().bytes();
    let bound = |raw: &[u8], types: &[u8], name: &str| {
        let bytes = compose(&[], types, &[(name, false, FUNCTION)]);
        let image = Image::parse(&bytes)?;
        let plan = image.bind_for(&Globals::default(), &Btf::parse(raw)?)?;
        let (_, program) = plan.programs().next().unwrap();
        Ok::<_, Error>(decoded(program, 0).3)
    };
    assert_eq!(bound(&raw, &types, "grab___right").unwrap(), 12);
    assert!(bound(&raw, &types, "grab___wrong").is_err());

    // Without a declared signature only the whole name counts, as in Rust.
    assert!(bound(&raw, &types, "grab___other").is_err());
    assert!(bound(&raw, &[], "grab___right").is_err());
    let last = Btf::parse(&raw).unwrap().type_count();
    kernel.add("grab___wrong", 12, 1, 11, &[]);
    let raw = kernel.bytes();
    for types in [&types[..], &[]] {
        let found = bound(&raw, types, "grab___wrong").unwrap();
        assert_eq!(usize::try_from(found).unwrap(), last + 1);
    }
}

#[test]
fn other_externals_have_to_exist() {
    for (name, shape) in [
        ("gone", FUNCTION),
        ("gone", ADDRESS),
        ("lost", ADDRESS),
        ("grab___wrong", FUNCTION),
        ("grab___wrong", ADDRESS),
    ] {
        let bound = bind(&[(name, false, shape)], |_, _| ());
        assert!(
            matches!(bound, Err(Error::Absent(absent)) if absent == name),
            "{name}"
        );
    }
    for name in ["grab___right", "queues"] {
        bind(&[(name, false, ADDRESS)], |_, _| ()).unwrap();
    }
}

#[test]
fn linux_gets_externals_described_as_definitions_under_the_same_numbers() {
    let described = bind(&[("queues", true, ADDRESS)], |_, types| {
        assert_eq!(types.data_sections().count(), 0);
        assert_eq!(types.type_count(), 10);
        let all: Vec<_> = types.definitions().collect();
        let shape = |id: u32| {
            let found = all.iter().find(|d| d.id() == id).unwrap();
            let name = types.identifier_at(found.name_offset()).unwrap_or_default();
            (
                String::from_utf8(name.to_vec()).unwrap(),
                format!("{:?}", found.kind()),
            )
        };
        let names: Vec<_> = (1..11).map(shape).collect();
        let raw = types.type_by_id(9).unwrap();
        assert!(raw.pointee().is_ok());
        names
    });
    let expected = [
        ("int", "Integer"),
        ("", "Prototype"),
        ("", "Prototype"),
        ("grab___right", "Function"),
        ("grab___wrong", "Function"),
        ("gone", "Function"),
        ("queues", "Variable"),
        ("lost", "Variable"),
        ("", "Pointer"),
        ("late", "Typedef"),
    ];
    let expected = expected.map(|(name, kind)| (name.to_owned(), kind.to_owned()));
    assert_eq!(described.unwrap(), expected);
}

#[test]
fn variables_in_an_arena_are_places_in_its_map() {
    let bound = |at: i32| {
        let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
        let arena = words(&[33, 0, 0, 4, 1 << 10]);
        let maps = section(&mut file, "maps", SectionKind::Data, &arena);
        symbol(&mut file, maps, "HEAP", SymbolKind::Data, 0, 20);
        let data = section(&mut file, ".addr_space.1", SectionKind::Data, &[7; 12]);
        let start = symbol(&mut file, data, "first", SymbolKind::Data, 0, 12);
        let code = [
            instruction(ADDRESS.0, 0, at),
            [0; 8],
            instruction(0x95, 0, 0),
        ]
        .concat();
        let text = section(&mut file, "syscall", SectionKind::Text, &code);
        symbol(&mut file, text, "entry", SymbolKind::Text, 0, 24);
        reference(&mut file, text, 0, start, ADDRESS.1);
        let bytes = file.write().unwrap();
        let plan = Image::parse(&bytes)?.bind(&Globals::default())?;
        assert_eq!(plan.initial_value("HEAP").unwrap(), [7; 12]);
        assert!(!plan.inventory().maps.contains_key(".addr_space.1"));
        Ok::<_, Error>(plan.programs().next().unwrap().1.instructions().to_vec())
    };
    let code = bound(8).unwrap();
    assert_eq!(
        code[8..16],
        [0, 0, 0, 0]
            .into_iter()
            .chain(8u32.to_ne_bytes())
            .collect::<Vec<u8>>()
    );
    for outside in [12, 4096] {
        assert!(matches!(bound(outside), Err(Error::Bounds(name)) if name == "HEAP"));
    }
}

#[test]
fn one_list_of_externals_is_enough() {
    let raw = kernel().bytes();
    let mut types = declarations();
    types.add(".ksyms", 15, 0, 0, &[]);
    let object = compose(&[], &types.bytes(), &[("queues", true, ADDRESS)]);
    let image = Image::parse(&object).unwrap();
    let bound = image.bind_for(&Globals::default(), &Btf::parse(&raw).unwrap());
    assert!(matches!(bound, Err(Error::Invalid(_))));
}

#[test]
fn a_list_that_leaves_the_types_is_an_error() {
    let raw = kernel().bytes();
    let bytes = declarations().bytes();
    let target = Btf::parse(&raw).unwrap();
    for (from, to) in [(4u32, 99u32), (4, 1), (15 << 24 | 5, 15 << 24 | 6)] {
        let at = (24..bytes.len() - 4)
            .step_by(4)
            .rfind(|&at| bytes[at..at + 4] == from.to_ne_bytes());
        let mut broken = bytes.clone();
        broken[at.unwrap()..][..4].copy_from_slice(&to.to_ne_bytes());
        let object = compose(&[], &broken, &[("queues", true, ADDRESS)]);
        let bound = Image::parse(&object)
            .and_then(|image| image.bind_for(&Globals::default(), &target).map(drop));
        assert!(bound.is_err(), "{to:#x}");
    }
}
