use object::write::{Object, Relocation, SectionId, Symbol, SymbolId, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags, SymbolKind,
    SymbolScope,
};

pub(crate) fn section(
    file: &mut Object<'_>,
    name: &str,
    kind: SectionKind,
    bytes: &[u8],
) -> SectionId {
    let id = file.add_section(Vec::new(), name.as_bytes().to_vec(), kind);
    file.append_section_data(id, bytes, 8);
    id
}

pub(crate) fn symbol(
    file: &mut Object<'_>,
    id: SectionId,
    name: &str,
    kind: SymbolKind,
    value: u64,
    size: u64,
) -> SymbolId {
    file.add_symbol(Symbol {
        name: name.as_bytes().to_vec(),
        value,
        size,
        kind,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(id),
        flags: SymbolFlags::None,
    })
}

pub(crate) fn reference(
    file: &mut Object<'_>,
    id: SectionId,
    offset: u64,
    symbol: SymbolId,
    r_type: u32,
) {
    file.add_relocation(
        id,
        Relocation {
            offset,
            symbol,
            addend: 0,
            flags: RelocationFlags::Elf { r_type },
        },
    )
    .unwrap();
}

fn source(reg: u8) -> u8 {
    if cfg!(target_endian = "little") {
        reg << 4
    } else {
        reg
    }
}

pub(crate) fn instruction(op: u8, reg: u8, imm: i32) -> [u8; 8] {
    let mut code = [op, source(reg), 0, 0, 0, 0, 0, 0];
    code[4..].copy_from_slice(&imm.to_ne_bytes());
    code
}

pub(crate) fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|n| n.to_ne_bytes()).collect()
}

pub(crate) fn fixture(relocation: u32, location: u64, duplicate: bool, target: i32) -> Vec<u8> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::Bpf, Endianness::default());
    let exit = instruction(0x95, 0, 0);
    let wide = instruction(0x18, 0, 0);
    let mov = instruction(0xb7, 0, 7);
    let _ = section(&mut file, "license", SectionKind::ReadOnlyData, b"GPL\0");
    let data = section(&mut file, ".rodata", SectionKind::ReadOnlyData, &[0; 16]);
    let scalar = symbol(&mut file, data, "SAMPLE", SymbolKind::Data, 8, 8);
    let maps = section(
        &mut file,
        "maps",
        SectionKind::Data,
        &words(&[2, 4, 8, 32, 0]),
    );
    let map = symbol(&mut file, maps, "CONFIG", SymbolKind::Data, 0, 20);
    let bodies = [
        exit,
        wide,
        [0; 8],
        instruction(0x85, 1, target),
        exit,
        mov,
        exit,
    ]
    .concat();
    let text = section(&mut file, ".text", SectionKind::Text, &bodies);
    symbol(&mut file, text, "unused", SymbolKind::Text, 0, 8);
    let helper = symbol(&mut file, text, "helper", SymbolKind::Text, 8, 32);
    symbol(&mut file, text, "leaf", SymbolKind::Text, 40, 16);
    reference(&mut file, text, 8, scalar, 1);
    let main = [
        wide,
        [0; 8],
        instruction(0x85, 1, -1),
        wide,
        [0; 8],
        exit,
        mov,
        exit,
    ]
    .concat();
    let trace = section(&mut file, "tp/test/event", SectionKind::Text, &main);
    symbol(&mut file, trace, "first", SymbolKind::Text, 0, 48);
    symbol(&mut file, trace, "second", SymbolKind::Text, 48, 16);
    reference(&mut file, trace, location, map, relocation);
    if duplicate {
        reference(&mut file, trace, location, map, relocation);
    }
    reference(&mut file, trace, 16, helper, 10);
    reference(&mut file, trace, 24, helper, 1);
    file.write().unwrap()
}
