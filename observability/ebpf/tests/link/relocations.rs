//! Independently encoded records. The guest also verifies genuine Clang
//! output, but its native kernel cannot exercise every target layout.

use super::elf::{instruction, reference, section, symbol, words};
use object::write::Object;
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind};
use rsl_ebpf::btf::{Btf, PointerSize};
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{CoreKind as K, CoreRelocation, Error, Image, Prepared};

const NAMES: &[u8] = b"\0S___local\0S\0field\0S___other\0int\0";
const LOCAL: u32 = 1;
const S: u32 = 11;
const FIELD: u32 = 13;
const OTHER: u32 = 19;
const INT: u32 = 29;
const STRUCT: u32 = 4 << 24;
const FLAG: u32 = 1 << 31;
const U32: [u32; 4] = [INT, 1 << 24, 4, 32];
const TRACE: &str = "tp/test/event";

fn n(x: usize) -> u32 {
    u32::try_from(x).unwrap()
}

fn btf(types: &[u32], names: &[u8]) -> Vec<u8> {
    let len = n(types.len()) * 4;
    let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    bytes.extend(words(&[24, 0, len, len, n(names.len())]));
    bytes.extend(words(types));
    bytes.extend(names);
    bytes
}

fn scalar(tag: u32, bits: u32) -> Vec<u32> {
    let mut records = vec![tag, STRUCT | 1, 128, FIELD, 2, bits];
    records.extend(U32);
    records
}

fn object() -> Object<'static> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    file
}

fn metadata(file: &mut Object<'_>, types: &[u32], code: &str, records: &[(u32, &str, u32)]) {
    let mut names = NAMES.to_vec();
    let mut add = |s: &str| {
        let offset = n(names.len());
        names.extend(s.as_bytes());
        names.push(0);
        offset
    };
    let mut group = vec![16, add(code), n(records.len())];
    for &(offset, accessor, kind) in records {
        group.extend([offset, 1, add(accessor), kind]);
    }
    let mut ext = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
    ext.extend(words(&[32, 0, 0, 0, 0, 0, n(group.len()) * 4]));
    ext.extend(words(&group));
    section(file, ".BTF", SectionKind::ReadOnlyData, &btf(types, &names));
    section(file, ".BTF.ext", SectionKind::ReadOnlyData, &ext);
}

fn program(types: &[u32], code: &[[u8; 8]], records: &[(u32, &str, u32)]) -> Vec<u8> {
    let mut file = object();
    let data = code.concat();
    let text = section(&mut file, TRACE, SectionKind::Text, &data);
    symbol(
        &mut file,
        text,
        "entry",
        SymbolKind::Text,
        0,
        data.len() as u64,
    );
    metadata(&mut file, types, TRACE, records);
    file.write().unwrap()
}

fn bind<'a>(bytes: &'a [u8], types: &[u32]) -> Result<Prepared<'a>, Error> {
    let raw = btf(types, NAMES);
    let target = Btf::parse(&raw)?.with_pointer_size(PointerSize::Bits64);
    Image::parse(bytes)?.bind_for(&Globals::default(), &target)
}

fn operand(
    src: &[u32],
    dst: &[u32],
    access: &str,
    k: K,
    original: i32,
) -> Result<CoreRelocation, Error> {
    let elf = program(
        src,
        &[instruction(0xb7, 0, original)],
        &[(0, access, k as u32)],
    );
    let plan = bind(&elf, dst)?;
    let result = plan.programs().next().unwrap().1.core_relocations()[0];
    Ok(result)
}

#[test]
fn shared_body_is_relocated_once_per_reachable_copy() {
    let mut file = object();
    let exit = instruction(0x95, 0, 0);
    let mov = instruction(0xb7, 0, 0);
    let call = instruction(0x85, 1, -1);
    let helper = section(&mut file, ".text", SectionKind::Text, &[mov, exit].concat());
    let target = symbol(&mut file, helper, "shared", SymbolKind::Text, 0, 16);
    let text = section(
        &mut file,
        TRACE,
        SectionKind::Text,
        &[call, exit, mov, call, exit].concat(),
    );
    symbol(&mut file, text, "a", SymbolKind::Text, 0, 16);
    symbol(&mut file, text, "b", SymbolKind::Text, 16, 24);
    for offset in [0, 24] {
        reference(&mut file, text, offset, target, 10);
    }
    metadata(&mut file, &scalar(LOCAL, 0), ".text", &[(0, "0:0", 0)]);
    let elf = file.write().unwrap();
    for offset in [12, 16] {
        let plan = bind(&elf, &scalar(S, offset * 8)).unwrap();
        assert_eq!(plan.source(), elf);
        assert_eq!(plan.programs().len(), 2);
        for (slot, (name, entry)) in [2usize, 3].into_iter().zip(plan.programs()) {
            assert_eq!(entry.core_relocations().len(), 1);
            let result = entry.core_relocations()[0];
            assert_eq!(result.kind, K::FieldByteOffset);
            assert_eq!(result.instruction, n(slot), "{name}");
            assert_eq!(result.value, Some(u64::from(offset)));
            assert_eq!(
                entry.instructions()[8 * slot + 4..8 * slot + 8],
                offset.to_ne_bytes()
            );
        }
    }
}

#[test]
fn promoted_fields_and_flexible_dimensions_follow_the_target() {
    #[rustfmt::skip]
    let local = [
        LOCAL, STRUCT | 1, 4, 0, 2, 0,
        0, STRUCT | 1, 4, FIELD, 3, 32,
        0, 3 << 24, 0, 4, 4, 0,
        INT, 1 << 24, 4, 32,
    ];
    #[rustfmt::skip]
    let target = [
        S, STRUCT | 1, 24, FIELD, 2, 64,
        0, 3 << 24, 0, 3, 3, 4,
        INT, 1 << 24, 4, 32,
    ];
    let result = operand(&local, &target, "1:0:0:3", K::FieldByteOffset, 20).unwrap();
    assert_eq!(result.value, Some(44));
    assert_eq!(
        operand(&local, &target, "0:0:0:4", K::FieldExists, 1)
            .unwrap()
            .value,
        Some(0)
    );
    assert_eq!(
        operand(&target, &local, "0:0:2", K::FieldByteOffset, 16)
            .unwrap()
            .value,
        Some(12)
    );
    assert!(operand(&target, &local, "0:0:4", K::FieldByteOffset, 24).is_err());
}

#[test]
fn bitfield_storage_widens_at_a_boundary_and_shifts_are_checked() {
    let bits = |offset: u32, width: u32| {
        [
            S,
            FLAG | STRUCT | 1,
            8,
            FIELD,
            2,
            offset | (width << 24),
            INT,
            1 << 24,
            4,
            (1 << 24) | 32,
        ]
    };
    let a = bits(1, 5);
    let b = bits(30, 7);
    for (kind, old, new) in [
        (K::FieldByteOffset, 0, 0),
        (K::FieldByteSize, 4, 8),
        (K::FieldSigned, 1, 1),
        (
            K::FieldLeftShift,
            58,
            if cfg!(target_endian = "little") {
                27
            } else {
                30
            },
        ),
        (K::FieldRightShift, 59, 57),
    ] {
        assert_eq!(operand(&a, &b, "0:0", kind, old).unwrap().value, Some(new));
    }
    assert!(operand(&a, &b, "0:0", K::FieldRightShift, 23).is_err());
}

#[test]
fn candidates_must_agree_and_missing_values_cannot_be_used() {
    let src = scalar(LOCAL, 0);
    let mut dst = scalar(S, 32);
    dst.extend([OTHER, STRUCT | 1, 8, FIELD, 2, 0]);
    for kind in [K::FieldExists, K::FieldByteOffset] {
        assert!(matches!(
            operand(&src, &dst, "0:0", kind, i32::from(kind == K::FieldExists)),
            Err(Error::Ambiguous(_))
        ));
    }
    dst[15] = 32;
    assert_eq!(
        operand(&src, &dst, "0:0", K::FieldByteOffset, 0)
            .unwrap()
            .value,
        Some(4)
    );
    let absent = [S, STRUCT, 0];
    assert_eq!(
        operand(&src, &absent, "0:0", K::FieldExists, 1)
            .unwrap()
            .value,
        Some(0)
    );
    assert_eq!(
        operand(&src, &absent, "0:0", K::FieldByteOffset, 0)
            .unwrap()
            .value,
        None
    );
    assert_eq!(
        operand(&src, &U32, "0", K::TypeSize, 128).unwrap().value,
        Some(0)
    );
    assert_eq!(
        operand(&src, &U32, "0", K::TypeIdLocal, 99).unwrap().value,
        Some(1)
    );
}

#[test]
fn graph_matching_distinguishes_aliases_prototypes_and_pointers() {
    #[rustfmt::skip]
    let local = [
        LOCAL, 8 << 24, 2, 0, 2 << 24, 3,
        0, (13 << 24) | 1, 4, 0, 4, INT, 1 << 24, 4, 32,
    ];
    let mut target = local;
    target[0] = S;
    assert_eq!(
        operand(&local, &target, "0", K::TypeMatches, 1)
            .unwrap()
            .value,
        Some(1)
    );
    target[14] |= 1 << 24;
    assert_eq!(
        operand(&local, &target, "0", K::TypeExists, 1)
            .unwrap()
            .value,
        Some(1)
    );
    assert_eq!(
        operand(&local, &target, "0", K::TypeMatches, 1)
            .unwrap()
            .value,
        Some(0)
    );
    target[8] = 2;
    assert!(matches!(
        operand(&target, &target, "0", K::TypeMatches, 1),
        Err(Error::Limit(_))
    ));
}

#[test]
fn unsigned_constants_must_fit_the_instruction_result_width() {
    let a = [LOCAL, (6 << 24) | 1, 4, FIELD, 7];
    let b = [S, (6 << 24) | 1, 4, FIELD, u32::MAX];
    // MOV64 sign extends its immediate. A 32-bit move zero extends.
    assert!(matches!(
        operand(&a, &b, "0", K::EnumValue, 7),
        Err(Error::Limit(_))
    ));
    let wide = program(&a, &[instruction(0x18, 0, 7), [0; 8]], &[(0, "0", 11)]);
    let plan = bind(&wide, &b).unwrap();
    let entry = plan.programs().next().unwrap().1;
    assert_eq!(entry.instructions()[4..8], u32::MAX.to_ne_bytes());
    assert_eq!(entry.instructions()[12..], [0; 4]);
    let program = program(&a, &[instruction(0xb4, 0, 7)], &[(0, "0", 11)]);
    let plan = bind(&program, &b).unwrap();
    let entry = plan.programs().next().unwrap().1;
    assert_eq!(entry.instructions()[4..8], u32::MAX.to_ne_bytes());
    assert_eq!(entry.core_relocations()[0].value, Some(u64::from(u32::MAX)));
}

#[test]
fn enum64_constants_are_matched_by_name_and_keep_both_words() {
    let a = [LOCAL, (6 << 24) | 1, 4, FIELD, 7];
    let b = [S, FLAG | (19 << 24) | 2, 8, OTHER, 5, 0, FIELD, 9, u32::MAX];
    let wide = [instruction(0x18, 0, 7), [0; 8]];
    let bytes = program(&a, &wide, &[(0, "0", 11)]);
    let plan = bind(&bytes, &b).unwrap();
    let entry = plan.programs().next().unwrap().1;
    assert_eq!(
        entry.core_relocations()[0].value,
        Some(0xffff_ffff_0000_0009)
    );
    assert_eq!(entry.instructions()[4..8], 9u32.to_ne_bytes());
    assert_eq!(entry.instructions()[12..], u32::MAX.to_ne_bytes());
    assert!(operand(&a, &b, "0", K::EnumValue, 7).is_err());
    assert_eq!(
        operand(&a, &b, "0", K::EnumValueExists, 1).unwrap().value,
        Some(1)
    );
    let absent = [S, 6 << 24, 4];
    let missing = bind(&bytes, &absent).unwrap();
    let instructions = missing.programs().next().unwrap().1.instructions();
    assert_eq!((instructions[0], instructions[8]), (0x85, 0x85));
}

#[test]
fn only_unsigned_and_pointer_memory_operands_resize() {
    let src = scalar(LOCAL, 0);
    let mut target = scalar(S, 64);
    target[8] = 8;
    target[9] = 64;
    for (original, new) in [(0x61, 0x79), (0x62, 0x7a), (0x63, 0x7b)] {
        let elf = program(&src, &[instruction(original, 0, 0)], &[(0, "0:0", 0)]);
        let plan = bind(&elf, &target).unwrap();
        let code = plan.programs().next().unwrap().1.instructions();
        assert_eq!(code[0], new);
        assert_eq!(code[2..4], 8i16.to_ne_bytes());
    }
    let wrong = program(&src, &[instruction(0x71, 0, 0)], &[(0, "0:0", 0)]);
    assert!(bind(&wrong, &target).is_err());
    target[9] |= 1 << 24;
    let signed = program(&src, &[instruction(0x61, 0, 0)], &[(0, "0:0", 0)]);
    let plan = bind(&signed, &target).unwrap();
    let entry = plan.programs().next().unwrap().1;
    assert_eq!(entry.core_relocations()[0].value, None);
    assert_eq!(entry.instructions()[0], 0x85);

    let ptr = [S, STRUCT | 1, 8, FIELD, 2, 0, 0, 2 << 24, 0];
    let elf = program(&ptr, &[instruction(0x79, 0, 0)], &[(0, "0:0", 0)]);
    let raw = btf(&ptr, NAMES);
    let b = Btf::parse(&raw)
        .unwrap()
        .with_pointer_size(PointerSize::Bits32);
    let plan = Image::parse(&elf)
        .unwrap()
        .bind_for(&Globals::default(), &b)
        .unwrap();
    assert_eq!(plan.programs().next().unwrap().1.instructions()[0], 0x61);
}

#[test]
fn a_module_alone_is_no_relocation_target() {
    let types = scalar(S, 0);
    let elf = program(&types, &[instruction(0x61, 0, 0)], &[(0, "0:0", 0)]);
    let raw = btf(&types, NAMES);
    let kernel = Btf::parse(&raw).unwrap();
    let raw = btf(&[0, 2 << 24, 0], b"\0");
    let module = Btf::parse_split(&raw, &kernel).unwrap();
    let image = Image::parse(&elf).unwrap();
    let result = image.bind_for(&Globals::default(), &module);
    assert!(matches!(result, Err(Error::Unsupported(_))));
}

#[test]
fn relocation_only_writes_a_whole_supported_instruction() {
    let types = scalar(S, 0);
    let slots = [instruction(0x18, 0, 0), [0; 8]];
    for records in [
        vec![(0, "0:0", 0), (0, "0:0", 0)],
        vec![(1, "0:0", 0)],
        vec![(8, "0:0", 0)],
        vec![(16, "0:0", 0)],
        vec![(0, "0:0", 13)],
    ] {
        let raw = program(&types, &slots, &records);
        assert!(bind(&raw, &types).is_err(), "{records:?}");
    }
    for op in [0x95, 0x85, 0xbf, 0x8f, 0x20, 0x16, 0x01] {
        let raw = program(&types, &[instruction(op, 0, 0)], &[(0, "0:0", 0)]);
        assert!(bind(&raw, &types).is_err(), "opcode {op:x}");
    }
    let mut large = scalar(S, 32768 * 8);
    large[2] = 32772;
    let load = program(&types, &[instruction(0x61, 0, 0)], &[(0, "0:0", 0)]);
    assert!(matches!(bind(&load, &large), Err(Error::Limit(_))));
    assert!(operand(&types, &types, "0:0", K::FieldByteOffset, 4).is_err());
}

#[test]
fn code_relocation_and_core_cannot_overwrite_each_other() {
    let types = scalar(S, 0);
    let mut file = object();
    let text = section(
        &mut file,
        TRACE,
        SectionKind::Text,
        &[instruction(0x18, 0, 0), [0; 8]].concat(),
    );
    symbol(&mut file, text, "main", SymbolKind::Text, 0, 16);
    let data = section(&mut file, ".rodata", SectionKind::ReadOnlyData, &[0; 8]);
    let var = symbol(&mut file, data, "OWNER", SymbolKind::Data, 0, 8);
    reference(&mut file, text, 0, var, 1);
    metadata(&mut file, &types, TRACE, &[(0, "0:0", 0)]);
    assert!(matches!(
        bind(&file.write().unwrap(), &types),
        Err(Error::Invalid("overlapping CO-RE and ELF relocation"))
    ));
}

#[test]
fn malformed_local_paths_never_become_absence_on_the_target() {
    let t = scalar(S, 0);
    for key in [
        "",
        ":",
        ":0",
        "0:",
        "0:+0",
        "-1:0",
        "0::0",
        "0:1",
        "0:0:3",
        "4294967296:0",
    ] {
        assert!(operand(&t, &U32, key, K::FieldExists, 1).is_err(), "{key}");
    }
    assert!(operand(&t, &t, "0:0", K::TypeExists, 1).is_err());
    assert!(operand(&t, &t, "0", K::EnumValueExists, 1).is_err());
    let too_long = "0:".repeat(64) + "0";
    let cyclic = [S, STRUCT | 1, 4, FIELD, 1, 0];
    assert!(matches!(
        operand(&cyclic, &t, &too_long, K::FieldExists, 1),
        Err(Error::Limit(_))
    ));
}
