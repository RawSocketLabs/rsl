//! Tables of indirect jumps, which LLVM writes as byte offsets in a section
//! of code.

use super::elf::{instruction, reference, section, symbol};
use object::write::Object;
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind};
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image, JumpTable, Program};

/// Four instructions that load the address of a table twice.
fn body() -> Vec<u8> {
    let wide = instruction(0x18, 0, 0);
    let exit = instruction(0x95, 0, 0);
    [wide, [0; 8], wide, [0; 8], exit, exit].concat()
}

/// An entry that calls a function, both with a table of their own. The
/// function starts 8 bytes into its section, the entry 48 bytes into its.
fn object(entry: &[u64], function: &[u64]) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let exit = instruction(0x95, 0, 0);
    let bytes: Vec<u8> = [entry, function]
        .concat()
        .iter()
        .flat_map(|offset| offset.to_ne_bytes())
        .collect();
    let tables = section(&mut file, ".jumptables", SectionKind::Data, &bytes);
    let size = |values: &[u64]| values.len() as u64 * 8;
    let first = symbol(
        &mut file,
        tables,
        "BPF.JT.0.0",
        SymbolKind::Data,
        0,
        size(entry),
    );
    let second = symbol(
        &mut file,
        tables,
        "BPF.JT.1.0",
        SymbolKind::Data,
        size(entry),
        size(function),
    );

    let code = [exit.to_vec(), body()].concat();
    let text = section(&mut file, ".text", SectionKind::Text, &code);
    symbol(&mut file, text, "unused", SymbolKind::Text, 0, 8);
    let callee = symbol(&mut file, text, "callee", SymbolKind::Text, 8, 48);
    for offset in [8, 24] {
        reference(&mut file, text, offset, second, 1);
    }

    let call = instruction(0x85, 1, -1);
    let code = [body(), call.to_vec(), body()].concat();
    let trace = section(&mut file, "tp/test/event", SectionKind::Text, &code);
    symbol(&mut file, trace, "other", SymbolKind::Text, 0, 48);
    symbol(&mut file, trace, "entry", SymbolKind::Text, 48, 56);
    reference(&mut file, trace, 48, callee, 10);
    reference(&mut file, trace, 56, first, 1);
    reference(&mut file, trace, 72, first, 1);
    file.write().unwrap()
}

fn linked(entry: &[u64], function: &[u64]) -> Result<Program, Error> {
    let bytes = object(entry, function);
    let plan = Image::parse(&bytes)?.bind(&Globals::default())?;
    let (_, program) = plan.programs().find(|(name, _)| *name == "entry").unwrap();
    Ok(program.clone())
}

#[test]
fn targets_move_with_their_function() {
    let program = linked(&[88, 96, 88], &[40, 48]).unwrap();
    let tables: Vec<_> = program.jump_tables().cloned().collect();
    let own = JumpTable {
        sites: vec![1, 3],
        targets: vec![5, 6, 5],
    };
    let called = JumpTable {
        sites: vec![7, 9],
        targets: vec![11, 12],
    };
    assert_eq!(tables, [own, called]);

    // The address of a value in a map, which the loader completes.
    for site in [1, 3, 7, 9] {
        let slot = &program.instructions()[site * 8..][..16];
        let register = if cfg!(target_endian = "little") {
            0x20
        } else {
            0x02
        };
        assert_eq!(slot[..4], [0x18, register, 0, 0]);
        assert_eq!(slot[4..], [0; 12]);
    }
}

#[test]
fn a_jump_must_stay_in_its_function() {
    // Before and after the entry, between two slots, and in the second
    // half of an instruction.
    for offset in [40, 104, 52, 64, u64::MAX] {
        let error = linked(&[88, offset], &[40]).unwrap_err();
        assert!(matches!(error, Error::Invalid("jump out of the function")));
    }
    assert!(linked(&[48, 96], &[8, 48]).is_ok());
}

#[test]
fn a_table_has_whole_entries_and_one_function() {
    fn table(start: u64, size: u64, shared: bool) -> Result<(), Error> {
        let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
        section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
        let tables = section(&mut file, ".jumptables", SectionKind::Data, &[0; 16]);
        let table = symbol(
            &mut file,
            tables,
            "BPF.JT.0.0",
            SymbolKind::Data,
            start,
            size,
        );
        let code = [body(), body()].concat();
        let text = section(&mut file, "tp/test/event", SectionKind::Text, &code);
        symbol(&mut file, text, "one", SymbolKind::Text, 0, 48);
        symbol(&mut file, text, "two", SymbolKind::Text, 48, 48);
        reference(&mut file, text, 0, table, 1);
        if shared {
            reference(&mut file, text, 48, table, 1);
        }
        let bytes = file.write().unwrap();
        Image::parse(&bytes)?.bind(&Globals::default()).map(|_| ())
    }

    table(0, 16, false).unwrap();
    for (start, size, shared) in [(0, 0, false), (0, 12, false), (4, 8, false), (0, 16, true)] {
        assert!(matches!(table(start, size, shared), Err(Error::Invalid(_))));
    }
}

/// Many entries that call one function, which has `tables` tables of
/// `cases` cases each.
fn shared(entries: u32, tables: u64, cases: usize) -> Result<(), Error> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let wide = [instruction(0x18, 0, 0), [0; 8]].concat();
    let exit = instruction(0x95, 0, 0);
    let code = [wide.repeat(usize::try_from(tables).unwrap()), exit.to_vec()].concat();
    let text = section(&mut file, ".text", SectionKind::Text, &code);
    let size = code.len() as u64;
    let callee = symbol(&mut file, text, "callee", SymbolKind::Text, 0, size);

    let count = usize::try_from(tables).unwrap() * cases;
    let bytes = (tables * 16).to_ne_bytes().repeat(count);
    let data = section(&mut file, ".jumptables", SectionKind::Data, &bytes);
    let size = cases as u64 * 8;
    for index in 0..tables {
        let name = format!("BPF.JT.0.{index}");
        let table = symbol(&mut file, data, &name, SymbolKind::Data, index * size, size);
        reference(&mut file, text, index * 16, table, 1);
    }

    let entry = [instruction(0x85, 1, -1), exit].concat();
    let code = entry.repeat(entries as usize);
    let trace = section(&mut file, "tp/test/event", SectionKind::Text, &code);
    for index in 0..u64::from(entries) {
        let name = format!("entry{index}");
        symbol(&mut file, trace, &name, SymbolKind::Text, index * 16, 16);
        reference(&mut file, trace, index * 16, callee, 10);
    }
    let bytes = file.write().unwrap();
    Image::parse(&bytes)?.bind(&Globals::default()).map(|_| ())
}

#[test]
fn the_tables_of_all_programs_have_a_limit() {
    shared(1, 64, 1).unwrap();
    let many = shared(1, 65, 1).unwrap_err();
    assert!(matches!(many, Error::Limit("jump tables per program")));

    shared(2, 1, 8192).unwrap();
    let long = shared(1024, 1, 8192).unwrap_err();
    assert!(matches!(long, Error::Limit("linked bytes")));
}
