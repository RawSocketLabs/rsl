//! Build small independent ELF fixtures with distinct virtual and file
//! addresses. No compiler, running process or Linux BPF API is involved.
#![cfg(feature = "elf")]

use object::Endianness::{self, Big, Little};
use object::elf::{self, PF_R, PF_W, PF_X};
use object::write::elf::{FileHeader, ProgramHeader, SectionHeader, Sym, Writer};
use rsl_ebpf::probe::{Error, Executable};
use rsl_ebpf::stack::Frame;

/// File offset of the text segment.
const TEXT: u64 = 256;

/// File offset of the initialized data.
const DATA: u64 = TEXT + 16;

fn note(endian: Endianness, pc: u64, counter: u64, strings: &[u8], wide: bool) -> Vec<u8> {
    let mut bytes = vec![];
    let mut put = |n: u64, width| {
        if endian == Little {
            bytes.extend_from_slice(&n.to_le_bytes()[..width]);
        } else {
            bytes.extend_from_slice(&n.to_be_bytes()[8 - width..]);
        }
    };
    let width = if wide { 8 } else { 4 };
    put(8, 4);
    put((width * 3 + strings.len()) as u64, 4);
    put(3, 4);
    bytes.extend_from_slice(b"stapsdt\0");
    for word in [pc, 0x1000, counter] {
        if endian == Little {
            bytes.extend_from_slice(&word.to_le_bytes()[..width]);
        } else {
            bytes.extend_from_slice(&word.to_be_bytes()[8 - width..]);
        }
    }
    bytes.extend_from_slice(strings);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

const LABEL: &[u8] = b"app\0done\x008@%rdi\0";

fn executable(endian: Endianness, wide: bool, notes: &[u8], functions: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = Writer::new(endian, wide, &mut out);
    writer.reserve_file_header();
    writer.reserve_program_headers(2);
    writer.reserve_until(usize::try_from(TEXT).unwrap());
    writer.reserve(32, 1);
    let note_at = writer.reserve(notes.len(), 4);
    writer.reserve_null_section_index();
    let text = writer.reserve_section_index();
    let text_name = writer.add_section_name(b".text");
    writer.reserve_section_index();
    let note_name = writer.add_section_name(b".note.stapsdt");
    writer.reserve_section_index();
    let base = writer.add_section_name(b".stapsdt.base");
    let name = writer.add_string(b"work");
    writer.reserve_null_symbol_index();
    for _ in functions {
        writer.reserve_symbol_index(Some(text));
    }
    writer.reserve_symtab_section_index();
    writer.reserve_strtab_section_index();
    writer.reserve_shstrtab_section_index();
    writer.reserve_symtab();
    writer.reserve_strtab();
    writer.reserve_shstrtab();
    writer.reserve_section_headers();

    writer
        .write_file_header(&FileHeader {
            os_abi: 0,
            abi_version: 0,
            e_type: if wide { elf::ET_DYN } else { elf::ET_EXEC },
            e_machine: match (endian, wide) {
                (Big, _) => elf::EM_S390,
                (Little, true) => elf::EM_X86_64,
                (Little, false) => elf::EM_386,
            },
            e_entry: 0x2000,
            e_flags: 0,
        })
        .unwrap();
    writer.write_align_program_headers();
    for (p_offset, p_vaddr, p_flags) in [(TEXT, 0x2000, PF_R | PF_X), (DATA, 0x5000, PF_R | PF_W)] {
        writer.write_program_header(&ProgramHeader {
            p_type: elf::PT_LOAD,
            p_flags,
            p_offset,
            p_vaddr,
            p_paddr: 0,
            p_filesz: 16,
            p_memsz: 32,
            p_align: 16,
        });
    }
    writer.pad_until(usize::try_from(TEXT).unwrap());
    writer.write(&[0; 32]);
    writer.write(notes);
    writer.write_null_symbol();
    for &st_value in functions {
        writer.write_symbol(&Sym {
            name: Some(name),
            section: Some(text),
            st_info: elf::STT_FUNC | 0x10,
            st_other: 0,
            st_shndx: 0,
            st_value,
            st_size: 1,
        });
    }
    writer.write_strtab();
    writer.write_shstrtab();
    writer.write_null_section_header();
    for (label, sh_type, sh_addr, sh_offset, sh_size) in [
        (text_name, elf::SHT_PROGBITS, 0x2000, TEXT, 16),
        (
            note_name,
            elf::SHT_NOTE,
            0,
            note_at as u64,
            notes.len() as u64,
        ),
        (base, elf::SHT_PROGBITS, 0x2000, TEXT, 1),
    ] {
        writer.write_section_header(&SectionHeader {
            name: Some(label),
            sh_type,
            sh_flags: 0,
            sh_addr,
            sh_offset,
            sh_size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: 4,
            sh_entsize: 0,
        });
    }
    writer.write_symtab_section_header(1);
    writer.write_strtab_section_header();
    writer.write_shstrtab_section_header();
    out
}

#[test]
fn symbols_and_sdt_notes_resolve_to_file_offsets_in_both_classes_and_orders() {
    for (endian, wide) in [(Little, false), (Little, true), (Big, true)] {
        let mut notes = note(endian, 0x1006, 0, LABEL, wide);
        notes.extend(note(endian, 0x1001, 0x4004, LABEL, wide));
        let bytes = executable(endian, wide, &notes, &[0x2003, 0x2003]);
        let elf = Executable::parse(&bytes).unwrap();
        assert_eq!(elf.function("work").unwrap(), TEXT + 3);
        assert!(matches!(elf.function("other"), Err(Error::Missing(_))));
        let sites = elf.usdt().unwrap();
        assert_eq!(sites.len(), 2);
        assert_eq!((sites[0].provider, sites[0].name), ("app", "done"));
        assert_eq!(sites[0].arguments, "8@%rdi");
        assert_eq!(sites[0].offset, TEXT + 1);
        assert_eq!(sites[0].semaphore.unwrap().get(), 276);
        assert_eq!(sites[1].offset, TEXT + 6);
        assert_eq!(sites[1].semaphore, None);
    }
}

/// Turn an x86-64 fixture into one of `PowerPC64` with this version of the ABI
/// and this `st_other` of its functions, which are at `address`.
fn powerpc(mut bytes: Vec<u8>, abi: u8, address: u64, other: u8) -> Vec<u8> {
    bytes[18..20].copy_from_slice(&elf::EM_PPC64.to_le_bytes());
    bytes[48] = abi;
    let value = address.to_le_bytes();
    let symbols: Vec<_> = (8..bytes.len() - 8)
        .filter(|&at| bytes[at..at + 8] == value)
        .collect();
    assert_eq!(symbols.len(), 2);
    for at in symbols {
        bytes[at - 3] = other;
    }
    bytes
}

/// Linux sets a probe of 32 bits, which would spoil two short instructions.
#[test]
fn functions_with_short_instructions_are_refused() {
    let arm = |address: u64| {
        let mut file = executable(Little, false, &[], &[address]);
        file[18..20].copy_from_slice(&elf::EM_ARM.to_le_bytes());
        file
    };
    let file = arm(0x2004);
    let direct = Executable::parse(&file).unwrap().function("work").unwrap();
    assert_eq!(direct, TEXT + 4);
    let file = arm(0x2005);
    let refused = Executable::parse(&file).unwrap().function("work");
    assert!(matches!(refused, Err(Error::Compact(name)) if name == "work"));

    // A USDT site has no such bit, but the symbol before it can tell.
    for (label, refused) in [(b"$t.0", true), (b"$a.0", false), (b"work", false)] {
        let notes = note(Little, 0x1004, 0, LABEL, false);
        let mut file = executable(Little, false, &notes, &[0x2004]);
        file[18..20].copy_from_slice(&elf::EM_ARM.to_le_bytes());
        let at = file.windows(4).position(|part| part == b"work").unwrap();
        file[at..at + 4].copy_from_slice(label);
        let sites = Executable::parse(&file).unwrap().usdt();
        assert_eq!(matches!(sites, Err(Error::Compact(_))), refused);
        assert_eq!(sites.is_ok(), !refused);
    }

    // An ordinary function, one for shared objects, microMIPS and MIPS16.
    let bytes = executable(Little, true, &[], &[0x2004, 0x2004]);
    for (other, probed) in [(0, true), (0x20, true), (0x80, false), (0xf0, false)] {
        let mut file = powerpc(bytes.clone(), 2, 0x2004, other);
        file[18..20].copy_from_slice(&elf::EM_MIPS.to_le_bytes());
        let elf = Executable::parse(&file).unwrap();
        assert_eq!(elf.function("work").is_ok(), probed, "{other:#x}");
    }
}

#[test]
fn powerpc_functions_are_probed_where_all_callers_pass() {
    let bytes = executable(Little, true, &[], &[0x2004, 0x2004]);
    for (other, distance) in [(0, 0), (1 << 5, 0), (2 << 5, 4), (3 << 5 | 3, 8)] {
        let file = powerpc(bytes.clone(), 2, 0x2004, other);
        let elf = Executable::parse(&file).unwrap();
        assert_eq!(elf.function("work").unwrap(), TEXT + 4 + distance);
    }

    // Outside the segment, and the encoding that has no meaning.
    for other in [4 << 5, 7 << 5] {
        let file = powerpc(bytes.clone(), 2, 0x2004, other);
        let elf = Executable::parse(&file).unwrap();
        assert!(elf.function("work").is_err(), "{other}");
    }

    // The symbols of the older ABI name descriptors.
    for abi in [0, 1] {
        let file = powerpc(bytes.clone(), abi, 0x2004, 0);
        assert!(matches!(Executable::parse(&file), Err(Error::Format)));
    }
}

#[test]
fn address_frames_require_a_matching_mapping_and_a_sized_function() {
    let bytes = executable(Little, true, &[], &[0x2001]);
    let elf = Executable::parse(&bytes).unwrap();
    let table = elf.symbols().unwrap();
    assert_eq!(table.resolve(Frame::Ip(0x2001)), None);
    assert_eq!(
        table.resolve(Frame::BuildId {
            id: [0; 20],
            offset: TEXT + 1
        }),
        None
    );
    for runtime in [0x111, 0x2001, 0x1_0000_0000] {
        let table = elf.symbols().unwrap().with_anchor("work", runtime).unwrap();
        let location = table.resolve(Frame::Ip(runtime)).unwrap();
        assert_eq!((location.name, location.displacement), ("work", 0));
        for ip in [runtime - 1, runtime + 1, 0, u64::MAX] {
            assert_eq!(table.resolve(Frame::Ip(ip)), None);
        }
    }
    assert!(elf.symbols().unwrap().with_anchor("absent", 0x111).is_err());
}

#[test]
fn a_nested_symbol_cannot_hide_the_end_of_an_outer_function() {
    use object::{Object, ObjectSection};
    let mut bytes = executable(Little, true, &[], &[0x2000, 0x2005]);
    let elf = object::File::parse(bytes.as_slice()).unwrap();
    let table = elf.section_by_name(".symtab").unwrap();
    let start = usize::try_from(table.file_range().unwrap().0).unwrap();

    // Make "work" twelve bytes long. The one-byte inner function uses
    // a suffix ("ork") of its name in the same ELF string table.
    bytes[start + 40..start + 48].copy_from_slice(&12u64.to_le_bytes());
    bytes[start + 48] += 1;
    let elf = Executable::parse(&bytes).unwrap();
    let symbols = elf.symbols().unwrap().with_anchor("work", 0x5000).unwrap();
    assert_eq!(symbols.resolve(Frame::Ip(0x5005)).unwrap().name, "ork");
    let outer = symbols.resolve(Frame::Ip(0x5007)).unwrap();
    assert_eq!((outer.name, outer.displacement), ("work", 7));
    assert_eq!(symbols.resolve(Frame::Ip(0x500c)), None);
}

#[test]
fn no_fallback_to_data_bss_or_an_ambiguous_function() {
    let bytes = executable(Little, true, &[], &[0x2001, 0x2002]);
    let elf = Executable::parse(&bytes).unwrap();
    assert!(matches!(elf.function("work"), Err(Error::Ambiguous(_))));
    assert_eq!(elf.usdt().unwrap(), []);
    for address in [0, 0x2010, 0x5000, u64::MAX] {
        let bytes = executable(Little, true, &[], &[address]);
        assert!(matches!(
            Executable::parse(&bytes).unwrap().function("work"),
            Err(Error::Mapping(_))
        ));
    }
    for size in 0..bytes.len() {
        assert!(Executable::parse(&bytes[..size]).is_err(), "cut at {size}");
    }
}

#[test]
fn bad_counters_notes_and_duplicate_sites_are_not_silently_skipped() {
    let valid = note(Little, 0x1000, 0, LABEL, true);
    let mut damaged = vec![valid[..valid.len() - 5].to_vec(), valid.repeat(2)];
    for at in [0, 4, 8, 12] {
        let mut bytes = valid.clone();
        bytes[at] ^= 1;
        damaged.push(bytes);
    }
    for strings in [
        &b"a\0b\0"[..],
        b"a\0\0\0",
        b"\0b\0arg\0",
        b"a\0b\0arg",
        b"a\0b\0\xff\0",
        b"a\0b\0\0x",
    ] {
        damaged.push(note(Little, 0x1000, 0, strings, true));
    }
    for (address, counter) in [
        (0x1000, 0x4001),
        (0x1000, 0x1000),
        (0x1000, 0x4010),
        (0x1000, u64::MAX),
        (0x4000, 0),
        (u64::MAX, 0),
    ] {
        damaged.push(note(Little, address, counter, LABEL, true));
    }
    for (index, notes) in damaged.iter().enumerate() {
        let bytes = executable(Little, true, notes, &[]);
        assert!(
            Executable::parse(&bytes).unwrap().usdt().is_err(),
            "note {index}"
        );
    }
}

#[test]
fn negative_prelink_delta_applies_to_both_nonzero_addresses() {
    let mut descriptor = note(Little, 0x3000, 0x6004, LABEL, true);
    descriptor[28..36].copy_from_slice(&0x3000u64.to_le_bytes());
    let bytes = executable(Little, true, &descriptor, &[]);
    let site = Executable::parse(&bytes).unwrap().usdt().unwrap()[0];
    assert_eq!(site.offset, TEXT);
    assert_eq!(u64::from(site.semaphore.unwrap().get()), DATA + 4);

    descriptor[36..44].copy_from_slice(&1u64.to_le_bytes());
    let bytes = executable(Little, true, &descriptor, &[]);
    assert!(matches!(
        Executable::parse(&bytes).unwrap().usdt(),
        Err(Error::Note(_))
    ));
}

#[test]
fn indirect_functions_cannot_fall_back_to_a_shadowed_ordinary_definition() {
    use object::{Object, ObjectSection};
    for definitions in [&[0x2000][..], &[0x2000, 0x2001]] {
        let mut bytes = executable(Little, true, &[], definitions);
        let elf = object::File::parse(bytes.as_slice()).unwrap();
        let symbols = elf.section_by_name(".symtab").unwrap();
        let start = usize::try_from(symbols.file_range().unwrap().0).unwrap();

        // The final ELF64 symbol has st_info at byte four. Symbol zero
        // precedes the one or two function definitions in this fixture.
        bytes[start + definitions.len() * 24 + 4] = 0x10 | elf::STT_GNU_IFUNC;
        assert!(matches!(
            Executable::parse(&bytes).unwrap().function("work"),
            Err(Error::Indirect(_))
        ));
    }
}

#[cfg(feature = "loader")]
#[test]
fn program_selection_survives_replacement_and_preserves_cookies() {
    use rsl_ebpf::program::ProbeFile;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("application");
    let notes = note(Little, 0x1001, 0x4004, LABEL, true);
    let bytes = executable(Little, true, &notes, &[0x2001]);
    std::fs::write(&path, bytes).unwrap();
    let file = ProbeFile::open(&path).unwrap();
    std::fs::rename(&path, path.with_extension("old")).unwrap();
    std::fs::write(&path, []).unwrap();
    let point = file.function("work").unwrap();
    assert_eq!(
        (point.offset(), point.cookie(), point.note()),
        (TEXT + 1, 0, None)
    );
    let event = file.usdt("app", "done").unwrap();
    assert_eq!(event.sites()[0].cookie(), 1);
    assert!(matches!(
        file.usdt("app", "missing"),
        Err(Error::Missing(_))
    ));
    assert!(ProbeFile::open(&path).unwrap().image().is_err());
}
