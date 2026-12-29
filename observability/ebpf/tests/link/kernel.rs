//! What an object asks of a kernel, answered from hand-written type
//! information. The guest proves that Linux agrees with the result.

use std::num::NonZeroU32;

use super::elf::{instruction, reference, section, symbol, words};
use object::write::{Object, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image, Program};

const OFFSET: u32 = 1;
const SIZE: u32 = 2;
const HAS_TYPE: u32 = 3;
const HAS_FUNCTION: u32 = 4;
const CONSTANT: u32 = 5;
const HAS_CONSTANT: u32 = 6;
const HAS_VARIABLE: u32 = 7;
const TYPE: u32 = 8;
const WIDE: u32 = 9;
const LONG: u32 = 10;
const ABSENT: u64 = 1 << 62;

/// Opcode and relocation type of a call and of an address.
pub(super) const FUNCTION: (u8, u32) = (0x85, 10);
pub(super) const ADDRESS: (u8, u32) = (0x18, 1);

/// Type information under construction.
pub(super) struct Types {
    /// All records.
    records: Vec<u32>,

    /// The string table.
    names: Vec<u8>,

    /// Where this string table starts among those of the base.
    first: usize,
}

impl Types {
    pub(super) fn new() -> Self {
        Self {
            records: Vec::new(),
            names: vec![0],
            first: 0,
        }
    }

    pub(super) fn name(&mut self, name: &str) -> u32 {
        let at = self.first + self.names.len();
        self.names.extend(name.as_bytes());
        self.names.push(0);
        at.try_into().unwrap()
    }

    /// Add a record of a kind with a member count and its size or type.
    pub(super) fn add(&mut self, name: &str, kind: u32, count: u32, size: u32, rest: &[u32]) {
        let name = if name.is_empty() { 0 } else { self.name(name) };
        self.records.extend([name, kind << 24 | count, size]);
        self.records.extend(rest);
    }

    /// Add a structure with members given as name, type and bit offset.
    fn structure(&mut self, name: &str, size: u32, members: &[(&str, u32, u32)]) {
        let mut rest = Vec::new();
        for &(member, ty, offset) in members {
            rest.extend([self.name(member), ty, offset]);
        }
        self.add(name, 4, members.len().try_into().unwrap(), size, &rest);
    }

    pub(super) fn bytes(&self) -> Vec<u8> {
        let types = u32::try_from(self.records.len() * 4).unwrap();
        let names = u32::try_from(self.names.len()).unwrap();
        let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
        bytes.extend(words(&[24, 0, types, types, names]));
        bytes.extend(words(&self.records));
        bytes.extend(&self.names);
        bytes
    }
}

/// A kernel with IDs in the order of the calls, from one.
pub(super) fn kernel() -> Types {
    let mut types = Types::new();
    types.add("int", 1, 0, 4, &[1 << 24 | 32]);
    types.add("", 2, 0, 1, &[]);
    types.structure("pair", 8, &[("a", 1, 0), ("b", 1, 32)]);
    types.add("", 3, 0, 0, &[3, 1, 4]);
    types.add("", 3, 0, 0, &[1, 1, 0]);
    let members = [
        ("id", 1, 0),
        ("next", 2, 64),
        ("pairs", 4, 128),
        ("tail", 5, 384),
    ];
    types.structure("task", 48, &members);
    types.add("task_t", 8, 0, 6, &[]);
    types.structure("twin", 8, &[("same", 1, 0), ("moved", 1, 0)]);
    types.structure(
        "twin",
        8,
        &[("same", 1, 0), ("moved", 1, 32), ("only", 1, 32)],
    );
    let (low, high) = (types.name("LOW"), types.name("HIGH"));
    types.add("level", 6, 1 << 31 | 2, 4, &[low, u32::MAX, high, 7]);
    types.add("", 13, 0, 0, &[]);
    types.add("grab", 12, 1, 11, &[]);
    types.add("queues", 14, 0, 3, &[1]);

    // An array of pointers, and one bit after it.
    types.add("", 3, 0, 0, &[2, 1, 3]);
    let (links, bit) = (types.name("links"), types.name("bit"));
    let members = [links, 14, 0, bit, 1, 1 << 24 | 0xc0];
    types.add("holder", 4, 1 << 31 | 2, 32, &members);
    for (value, size) in [(1, 4), (2, 8)] {
        let (same, other) = (types.name("SAME"), types.name("OTHER"));
        types.add("mode", 6, 2, 4, &[same, 9, other, value]);
        types.structure("uneven", size, &[("first", 1, 0)]);
    }
    types
}

/// A module whose types follow those of [`kernel`].
fn module(kernel: &Types) -> Types {
    let mut types = Types {
        records: Vec::new(),
        names: Vec::new(),
        first: kernel.names.len(),
    };
    types.add("track", 12, 1, 11, &[]);
    types.add("grab", 12, 1, 11, &[]);
    types.add("table", 14, 0, 3, &[1]);
    types.structure("entry", 8, &[("key", 1, 32)]);
    types
}

fn question(kind: u32, width: u32, path: &str) -> Vec<u8> {
    let mut bytes = vec![0; 8];
    bytes.extend(words(&[kind, width, path.len().try_into().unwrap()]));
    bytes.extend(path.as_bytes());
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes
}

/// An object with questions and with references to undefined symbols, one
/// instruction each.
fn object(questions: &[u8], externals: &[(&str, (u8, u32))]) -> Vec<u8> {
    let strong: Vec<_> = externals
        .iter()
        .map(|&(name, how)| (name, false, how))
        .collect();
    compose(questions, &[], &strong)
}

/// The same with type information. Each symbol says whether it is weak.
pub(super) fn compose(
    questions: &[u8],
    types: &[u8],
    externals: &[(&str, bool, (u8, u32))],
) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    if !questions.is_empty() {
        let name = ".rodata.rsl.kernel";
        section(&mut file, name, SectionKind::ReadOnlyData, questions);
    }
    if !types.is_empty() {
        section(&mut file, ".BTF", SectionKind::ReadOnlyData, types);
    }
    let mut code = Vec::new();
    let mut sites = Vec::new();
    for &(_, _, (opcode, _)) in externals {
        sites.push(code.len() as u64);
        if opcode == FUNCTION.0 {
            code.extend(instruction(opcode, 1, -1));
        } else {
            code.extend(instruction(opcode, 0, 0));
            code.extend([0; 8]);
        }
    }
    code.extend(instruction(0x95, 0, 0));
    let text = section(&mut file, "tp/test/event", SectionKind::Text, &code);
    symbol(
        &mut file,
        text,
        "entry",
        SymbolKind::Text,
        0,
        code.len() as u64,
    );
    for (&(name, weak, (_, kind)), site) in externals.iter().zip(sites) {
        let external = file.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: 0,
            size: 0,
            kind: SymbolKind::Unknown,
            scope: SymbolScope::Unknown,
            weak,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        reference(&mut file, text, site, external, kind);
    }
    file.write().unwrap()
}

/// Bind to [`kernel`] and return the first words of the questions.
fn answers(questions: &[Vec<u8>]) -> Result<Vec<u64>, Error> {
    answers_of(&kernel(), questions)
}

/// The same for another kernel.
fn answers_of(kernel: &Types, questions: &[Vec<u8>]) -> Result<Vec<u64>, Error> {
    let raw = kernel.bytes();
    let target = Btf::parse(&raw)?;
    let object = object(&questions.concat(), &[]);
    let plan = Image::parse(&object)?.bind_for(&Globals::default(), &target)?;
    let section = plan.initial_value(".rodata.rsl.kernel").unwrap();
    let mut at = 0;
    let mut found = Vec::new();
    for question in questions {
        found.push(u64::from_ne_bytes(section[at..at + 8].try_into().unwrap()));
        assert_eq!(section[at + 8..at + question.len()], question[8..]);
        at += question.len();
    }
    Ok(found)
}

fn answer(kind: u32, width: u32, path: &str) -> Result<u64, Error> {
    answers(&[question(kind, width, path)]).map(|found| found[0])
}

/// Instruction as opcode, source register, offset and immediate.
pub(super) fn decoded(program: &Program, index: usize) -> (u8, u8, i16, i32) {
    let slot = &program.instructions()[index * 8..index * 8 + 8];
    let source = if cfg!(target_endian = "little") {
        slot[1] >> 4
    } else {
        slot[1] & 15
    };
    (
        slot[0],
        source,
        i16::from_ne_bytes([slot[2], slot[3]]),
        i32::from_ne_bytes(slot[4..8].try_into().unwrap()),
    )
}

#[test]
fn members_are_found_through_structures_arrays_and_type_names() {
    for (path, width, offset) in [
        ("task.id", 4, 0),
        ("task.next", 8, 8),
        ("task.pairs", 32, 16),
        ("task.pairs[3]", 8, 40),
        ("task.pairs[1].b", 4, 28),
        ("task.tail[2]", 4, 56),
        ("task_t.pairs[0].b", 4, 20),
        ("twin.same", 4, 0),
        ("twin.only", 4, 4),
        ("holder.links[2]", 8, 16),
        ("uneven.first", 4, 0),
    ] {
        assert_eq!(answer(OFFSET, width, path).unwrap(), offset, "{path}");
    }
    for (path, size) in [
        ("task", 48),
        ("task_t", 48),
        ("task.pairs", 32),
        ("task.tail", 0),
        ("holder.links", 24),
        ("level", 4),
        ("int", 4),
    ] {
        assert_eq!(answer(SIZE, 0, path).unwrap(), size, "{path}");
    }
    assert_eq!(answer(TYPE, 0, "task").unwrap(), 6);
    assert_eq!(answer(CONSTANT, 0, "level.HIGH").unwrap(), 7);
    assert_eq!(answer(CONSTANT, 0, "mode.SAME").unwrap(), 9);
    assert_eq!(answer(CONSTANT, 0, "level.LOW").unwrap(), u64::MAX);
}

#[test]
fn an_address_is_as_wide_as_in_the_kernel() {
    let ask = |size: u32, kind, width, path: &str| {
        let mut kernel = kernel();
        kernel.add("long unsigned int", 1, 0, size, &[size * 8]);
        answers_of(&kernel, &[question(kind, width, path)]).map(|found| found[0])
    };
    for size in [4, 8] {
        let wide = u64::from(size);
        assert_eq!(ask(size, LONG, 0, "any text").unwrap(), wide);
        assert_eq!(ask(size, WIDE, 8, "task.next").unwrap(), 8);
        assert_eq!(ask(size, SIZE, 8, "task.next").unwrap(), wide);

        // An array of pointers steps by their size.
        assert_eq!(ask(size, WIDE, 8, "holder.links[2]").unwrap(), 2 * wide);
        assert_eq!(ask(size, SIZE, 0, "holder.links").unwrap(), 3 * wide);
    }

    // An int is as wide as an address of 32 bits only, and a fixed number of
    // 64 bits is never one.
    assert_eq!(ask(4, WIDE, 8, "task.id").unwrap(), 0);
    assert!(matches!(
        ask(8, WIDE, 8, "task.id"),
        Err(Error::FieldWidth { field, kernel: 4, program: 8 }) if field == "task.id"
    ));
    assert!(matches!(
        ask(4, WIDE, 8, "task.pairs[1]"),
        Err(Error::FieldWidth { kernel: 8, .. })
    ));
    assert!(matches!(
        ask(4, OFFSET, 8, "task.next"),
        Err(Error::FieldWidth { kernel: 4, .. })
    ));

    // Without a type for it, an address has the eight bytes of BPF.
    assert_eq!(answer(LONG, 0, "any text").unwrap(), 8);
}

#[test]
fn a_field_of_another_size_or_with_two_places_is_refused() {
    assert!(matches!(
        answer(OFFSET, 8, "task.id"),
        Err(Error::FieldWidth { field, kernel: 4, program: 8 }) if field == "task.id"
    ));
    for (kind, name) in [
        (OFFSET, "twin.moved"),
        (SIZE, "uneven"),
        (CONSTANT, "mode.OTHER"),
        (TYPE, "twin"),
    ] {
        let two = answer(kind, 4, name);
        assert!(
            matches!(two, Err(Error::Ambiguous(path)) if path == name),
            "{name}"
        );
    }
    let bit = answer(OFFSET, 4, "holder.bit");
    assert!(matches!(bit, Err(Error::Unsupported(what)) if what.contains("holder.bit")));

    // They exist all the same.
    for path in [
        "twin.moved",
        "uneven",
        "holder.bit",
        "holder.links",
        "level",
    ] {
        assert_eq!(answer(HAS_TYPE, 0, path).unwrap(), 1, "{path}");
    }
}

#[test]
fn something_absent_needs_a_check() {
    for (kind, path) in [
        (OFFSET, "task.gone"),
        (OFFSET, "gone.id"),
        (OFFSET, "task.pairs[4]"),
        (OFFSET, "task.id.deeper"),
        (OFFSET, "task.id[0]"),
        (SIZE, "gone"),
        (TYPE, "gone"),
        (TYPE, "task_t"),
        (CONSTANT, "level.MIDDLE"),
        (CONSTANT, "gone.LOW"),
    ] {
        let missing = answer(kind, 4, path);
        assert!(
            matches!(missing, Err(Error::Absent(name)) if name == path),
            "{path}"
        );
    }

    // A check for a type covers its members, in any order.
    let found = answers(&[
        question(OFFSET, 4, "gone.id"),
        question(HAS_TYPE, 0, "gone"),
        question(TYPE, 0, "gone"),
        question(HAS_TYPE, 0, "task.pairs"),
        question(HAS_TYPE, 0, "task.gone"),
        question(OFFSET, 4, "task.gone[1]"),
        question(HAS_CONSTANT, 0, "level.MIDDLE"),
        question(CONSTANT, 0, "level.MIDDLE"),
        question(HAS_CONSTANT, 0, "level.LOW"),
        question(HAS_FUNCTION, 0, "grab"),
        question(HAS_FUNCTION, 0, "queues"),
        question(HAS_VARIABLE, 0, "queues"),
        question(HAS_VARIABLE, 0, "grab"),
    ]);
    let expected = [ABSENT, 0, ABSENT, 1, 0, ABSENT, 0, ABSENT, 1, 1, 0, 1, 0];
    assert_eq!(found.unwrap(), expected);

    // A type that is there says nothing about a member that is not.
    let typo = answers(&[
        question(HAS_TYPE, 0, "task"),
        question(OFFSET, 4, "task.gone"),
    ]);
    assert!(matches!(typo, Err(Error::Absent(name)) if name == "task.gone"));

    // A check covers no other name that starts the same.
    let other = answers(&[
        question(HAS_TYPE, 0, "gone"),
        question(OFFSET, 4, "gone_too.id"),
    ]);
    assert!(matches!(other, Err(Error::Absent(name)) if name == "gone_too.id"));
}

#[test]
fn malformed_questions_are_errors() {
    let valid = question(OFFSET, 4, "task.id");
    let mut long = valid.clone();
    long[16..20].copy_from_slice(&u32::MAX.to_ne_bytes());
    let mut text = valid.clone();
    text[20] = 0xff;
    for (name, broken) in [
        ("cut", valid[..16].to_vec()),
        ("length", long),
        ("text", text),
        ("empty", question(OFFSET, 4, "")),
        ("kind", question(99, 4, "task.id")),
        ("enum", question(CONSTANT, 0, "level")),
        ("trailing", [valid.clone(), vec![0; 8]].concat()),
    ] {
        let raw = kernel().bytes();
        let target = Btf::parse(&raw).unwrap();
        let object = object(&broken, &[]);
        let bound = Image::parse(&object)
            .unwrap()
            .bind_for(&Globals::default(), &target);
        assert!(matches!(bound, Err(Error::Invalid(_))), "{name}");
    }
    for path in [
        "task.pairs[x]",
        "task.pairs[1",
        "task.pairs[1]b",
        "task.tail[4294967295]",
    ] {
        let bound = answer(OFFSET, 4, path);
        assert!(matches!(bound, Err(Error::Unsupported(_))), "{path}");
    }
}

#[test]
fn undefined_symbols_come_from_the_kernel_and_then_from_modules() {
    let base = kernel();
    let raw = base.bytes();
    let target = Btf::parse(&raw).unwrap();
    let extra = module(&base).bytes();
    let id = NonZeroU32::new(77).unwrap();
    let modules = [Btf::parse_split(&extra, &target)
        .unwrap()
        .with_object_id(id)];
    let bytes = object(
        &question(OFFSET, 4, "entry.key"),
        &[
            ("grab", FUNCTION),
            ("track", FUNCTION),
            ("queues", ADDRESS),
            ("table", ADDRESS),
            ("track", FUNCTION),
        ],
    );
    let image = Image::parse(&bytes).unwrap();
    let globals = Globals::default();
    assert!(matches!(image.bind(&globals), Err(Error::Target(_))));
    assert!(matches!(
        image.bind_for(&globals, &target),
        Err(Error::Absent(_))
    ));

    let plan = image.bind_with(&globals, &target, &modules).unwrap();
    let (_, program) = plan.programs().next().unwrap();
    let code: Vec<_> = [0, 1, 2, 4, 6].map(|i| decoded(program, i)).into();
    let expected = [
        (0x85, 2, 0, 12),
        (0x85, 2, 1, 20),
        (0x18, 3, 0, 13),
        (0x18, 3, 0, 22),
        (0x85, 2, 1, 20),
    ];
    assert_eq!(code, expected);
    assert_eq!(program.modules(), [id]);
    assert_eq!(program.module_variables(), [(4, id)]);

    // The module's own types bring those of the kernel.
    assert!(image.bind_for(&globals, &modules[0]).is_ok());

    // Linux needs the module's ID to find it again.
    let nameless = [Btf::parse_split(&extra, &target).unwrap()];
    let bound = image.bind_with(&globals, &target, &nameless);
    assert!(matches!(bound, Err(Error::Unsupported(_))));
}

#[test]
fn a_kernel_function_can_have_its_earlier_name() {
    let mut types = kernel();
    for name in ["bpf_queue_impl", "bpf_wait_impl", "bpf_wait", "track_impl"] {
        types.add(name, 12, 1, 11, &[]);
    }
    let raw = types.bytes();
    let target = Btf::parse(&raw).unwrap();
    let checks = question(HAS_FUNCTION, 0, "bpf_queue");
    let bytes = object(&checks, &[("bpf_queue", FUNCTION), ("bpf_wait", FUNCTION)]);
    let plan = Image::parse(&bytes)
        .unwrap()
        .bind_for(&Globals::default(), &target)
        .unwrap();
    let (_, program) = plan.programs().next().unwrap();
    assert_eq!(decoded(program, 0), (0x85, 2, 0, 20));
    assert_eq!(decoded(program, 1), (0x85, 2, 0, 22));

    // Only the kernel's own functions for programs changed names like this.
    let bytes = object(&checks, &[("track", FUNCTION)]);
    let bound = Image::parse(&bytes)
        .unwrap()
        .bind_for(&Globals::default(), &target);
    assert!(matches!(bound, Err(Error::Absent(name)) if name == "track"));
}

#[test]
fn absent_symbols_become_a_call_that_the_verifier_must_not_reach() {
    let raw = kernel().bytes();
    let target = Btf::parse(&raw).unwrap();
    let checks = [
        question(HAS_FUNCTION, 0, "gone"),
        question(HAS_VARIABLE, 0, "lost"),
    ]
    .concat();
    let bytes = object(&checks, &[("gone", FUNCTION), ("lost", ADDRESS)]);
    let plan = Image::parse(&bytes)
        .unwrap()
        .bind_for(&Globals::default(), &target)
        .unwrap();
    let (_, program) = plan.programs().next().unwrap();
    for index in 0..3 {
        assert_eq!(decoded(program, index), (0x85, 0, 0, 2_002_000_000));
    }

    // A check for a function says nothing about a variable.
    let bytes = object(&checks, &[("lost", FUNCTION)]);
    let bound = Image::parse(&bytes)
        .unwrap()
        .bind_for(&Globals::default(), &target);
    assert!(matches!(bound, Err(Error::Absent(name)) if name == "lost"));
}

#[test]
fn a_reference_has_the_relocation_of_its_instruction() {
    let raw = kernel().bytes();
    let target = Btf::parse(&raw).unwrap();
    for (name, shape) in [("grab", (0x85, 1)), ("queues", (0x18, 10))] {
        let bytes = object(&[], &[(name, shape)]);
        let bound = Image::parse(&bytes)
            .unwrap()
            .bind_for(&Globals::default(), &target);
        assert!(matches!(bound, Err(Error::Unsupported(_))), "{name}");
    }
}
