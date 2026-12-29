//! Resolve userspace functions and `SystemTap` USDT notes in an ELF file.
//!
//! All addresses returned here are **file offsets**. An executable, PIE
//! or shared library can be mapped at a different base on every run. A
//! Linux uprobe names the inode and offset, so no process map is needed.
//! This module performs no I/O. With `loader`, use
//! `program::ProbeFile` to tie sites to an open file during attachment.

use std::num::NonZeroU32;

pub mod aarch64;
pub mod arm;
pub mod loongarch64;
pub mod mips64;
mod operand;
pub use operand::{Argument, Source};
pub mod powerpc;
pub mod powerpc64;
pub mod riscv64;
pub mod s390x;
mod symbols;
pub use symbols::{Location, Symbols};
pub mod x86_64;

use object::elf::{self, PF_W, PF_X};
use object::read::elf::NoteIterator;
use object::{
    Architecture, BinaryFormat, Endianness, FileFlags, Object, ObjectKind, ObjectSection,
    ObjectSegment, ObjectSymbol, SectionKind, SegmentFlags, SymbolFlags, SymbolKind,
};

/// A malformed or unsupported executable, or a lookup without a unique answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The object reader rejected a table, name, note or segment.
    #[error("reading executable: {0}")]
    Elf(#[from] object::Error),

    /// Only ELF executables and shared objects with direct function addresses are supported.
    #[error("expected an executable or shared ELF with direct function addresses")]
    Format,

    /// An address falls outside the required file-backed load segment.
    #[error("invalid executable mapping for {0}")]
    Mapping(&'static str),

    /// The requested function or event was absent.
    #[error("no definition for {0}")]
    Missing(String),

    /// Conflicting definitions prevent a deterministic attachment.
    #[error("ambiguous probe definition for {0}")]
    Ambiguous(String),

    /// A name also selects a dynamic resolver rather than a fixed entry.
    #[error("{0} names an indirect function, select an unambiguous direct symbol")]
    Indirect(String),

    /// The function has instructions of 16 bits (Thumb, MIPS16 or
    /// `microMIPS`), in which Linux cannot set a probe.
    #[error("{0} has instructions of 16 bits, which Linux cannot probe")]
    Compact(String),

    /// An SDT descriptor does not follow the `SystemTap` note ABI.
    #[error("invalid .note.stapsdt {0}")]
    Note(&'static str),

    /// A producer used an argument location outside the supported ABI.
    #[error("unsupported USDT argument {0}")]
    Argument(String),
}

/// A single application event site. One provider and event name can occur
/// at many addresses, each with its own argument expressions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsdtSite<'data> {
    /// Namespace supplied by the instrumented application.
    pub provider: &'data str,

    /// Event name within the provider.
    pub name: &'data str,

    /// Exact architecture-specific argument string. Empty for a marker.
    pub arguments: &'data str,

    /// File offset of the instruction to probe.
    pub offset: u64,

    /// File offset of the optional 16-bit reference counter.
    pub semaphore: Option<NonZeroU32>,
}

/// The file-backed part of a `PT_LOAD` segment, ordered by virtual address.
struct Load {
    /// First virtual address.
    start: u64,

    /// Exclusive virtual end of the initialized bytes.
    end: u64,

    /// First file byte mapped by this segment.
    file: u64,

    /// ELF segment permissions.
    flags: u32,
}

/// What the symbol table says about one function.
#[derive(Clone, Copy, Eq, PartialEq)]
struct FunctionSymbol {
    /// Address of the function as a pointer to it holds it.
    address: u64,

    /// Distance from the outer entry to the inner one, as `PowerPC64` encodes
    /// it in the upper three bits of `st_other`. Zero on other machines.
    distance: u8,
}

/// Do the function symbols of this `PowerPC64` file name code? In version 1 of
/// the ABI they name descriptors.
fn has_direct_functions(elf: &object::File<'_>) -> bool {
    matches!(elf.flags(), FileFlags::Elf { e_flags, .. } if e_flags & elf::EF_PPC64_ABI == 2)
}

/// A borrowed executable and its checked load mappings.
pub struct Executable<'data> {
    /// Original, unmodified ELF, including both symbol tables.
    elf: object::File<'data>,

    /// Non-overlapping file-backed ranges.
    loads: Vec<Load>,
}

impl<'data> Executable<'data> {
    /// Parse little- or big-endian executable bytes. Supports i386,
    /// x86-64, `AArch64`, `LoongArch64`, RISC-V, s390x, 32-bit ARM, MIPS64 and
    /// 32-bit `PowerPC` direct code symbols, and those of `PowerPC64` with
    /// version 2 of its ELF ABI.
    ///
    /// # Errors
    ///
    /// Rejects relocatable objects, other ABIs and invalid or ambiguous loads.
    pub fn parse(bytes: &'data [u8]) -> Result<Self, Error> {
        let elf = object::File::parse(bytes)?;
        if elf.format() != BinaryFormat::Elf
            || !matches!(elf.kind(), ObjectKind::Executable | ObjectKind::Dynamic)
            || !matches!(
                elf.architecture(),
                Architecture::I386
                    | Architecture::X86_64
                    | Architecture::Aarch64
                    | Architecture::Riscv32
                    | Architecture::Riscv64
                    | Architecture::S390x
                    | Architecture::LoongArch64
                    | Architecture::Arm
                    | Architecture::Mips64
                    | Architecture::PowerPc
                    | Architecture::PowerPc64
            )
            || elf.architecture() == Architecture::PowerPc64 && !has_direct_functions(&elf)
        {
            return Err(Error::Format);
        }
        let mut loads = Vec::new();
        for segment in elf.segments() {
            let (file, len) = segment.file_range();
            if len == 0 {
                continue;
            }
            let SegmentFlags::Elf { p_flags } = segment.flags() else {
                return Err(Error::Format);
            };
            let start = segment.address();
            if len > segment.size()
                || file
                    .checked_add(len)
                    .is_none_or(|end| end > bytes.len() as u64)
                || start.checked_add(segment.size()).is_none()
            {
                return Err(Error::Mapping("PT_LOAD"));
            }
            loads.push(Load {
                start,
                end: start + len,
                file,
                flags: p_flags,
            });
        }
        loads.sort_unstable_by_key(|s| s.start);
        if !loads.iter().any(|s| s.flags & PF_X != 0)
            || loads.windows(2).any(|pair| pair[0].end > pair[1].start)
        {
            return Err(Error::Mapping("PT_LOAD"));
        }
        Ok(Self { elf, loads })
    }

    /// Look up a defined `STT_FUNC` by its exact ELF name. A definition
    /// repeated in the dynamic and ordinary tables is accepted at one address.
    ///
    /// A function of `PowerPC64` can have a second entry behind a few
    /// instructions, which callers in the same file use. All callers pass that
    /// one, so this is its address.
    ///
    /// # Errors
    ///
    /// Reports a missing or ambiguous function, an indirect function, one with
    /// instructions of 16 bits, corrupt metadata or a symbol outside executable file bytes.
    pub fn function(&self, name: &str) -> Result<u64, Error> {
        let symbol = self.function_symbol(name)?;
        let inner = if self.elf.architecture() == Architecture::PowerPc64 {
            // The distance is a power of two, where one instruction has 4
            // bytes. Zero and one both mean the same entry.
            match symbol.distance {
                0 | 1 => 0,
                7 => return Err(Error::Format),
                power => 1 << power,
            }
        } else {
            0
        };
        let entry = symbol.address.checked_add(inner).ok_or(Error::Format)?;
        self.translate(entry, false)
    }

    /// Find the only function with this name.
    fn function_symbol(&self, name: &str) -> Result<FunctionSymbol, Error> {
        let mut found = None;
        for symbol in self.elf.symbols().chain(self.elf.dynamic_symbols()) {
            if symbol.kind() != SymbolKind::Text
                || symbol.is_undefined()
                || symbol.name_bytes()? != name.as_bytes()
                || name.is_empty()
            {
                continue;
            }
            // The object reader classifies IFUNC as text but excludes
            // it from is_definition. Never pick an older plain alias.
            if matches!(symbol.flags(), SymbolFlags::Elf { st_info, .. } if st_info & 15 == elf::STT_GNU_IFUNC)
            {
                return Err(Error::Indirect(name.into()));
            }
            let SymbolFlags::Elf { st_info, st_other } = symbol.flags() else {
                return Err(Error::Format);
            };
            if !symbol.is_definition() || st_info & 15 != elf::STT_FUNC {
                return Err(Error::Format);
            }
            let compact = match self.elf.architecture() {
                Architecture::Arm => symbol.address() % 2 == 1,
                Architecture::Mips64 => st_other >= 1 << 7,
                _ => false,
            };
            if compact {
                return Err(Error::Compact(name.into()));
            }
            let value = FunctionSymbol {
                address: symbol.address(),
                distance: if self.elf.architecture() == Architecture::PowerPc64 {
                    st_other >> 5
                } else {
                    0
                },
            };
            if found
                .replace(value)
                .is_some_and(|previous| previous != value)
            {
                return Err(Error::Ambiguous(name.into()));
            }
        }
        found.ok_or_else(|| Error::Missing(name.into()))
    }

    fn translate(&self, address: u64, semaphore: bool) -> Result<u64, Error> {
        let limit = self.loads.partition_point(|s| s.start <= address);
        let error = || {
            Error::Mapping(if semaphore {
                "USDT semaphore"
            } else {
                "instruction"
            })
        };
        let segment = self.loads[..limit].last().ok_or_else(error)?;
        let width = if semaphore { 2 } else { 1 };
        let permissions = if semaphore {
            segment.flags & (PF_W | PF_X) == PF_W && address % 2 == 0
        } else {
            segment.flags & PF_X != 0
        };
        if !permissions
            || address
                .checked_add(width)
                .is_none_or(|end| end > segment.end)
        {
            return Err(error());
        }
        Ok(segment.file + (address - segment.start))
    }

    /// Enumerate all static trace sites in file order of their instructions.
    /// A file without notes has an empty inventory.
    ///
    /// # Errors
    ///
    /// Rejects malformed or duplicate descriptors, invalid load addresses
    /// and reference counters that Linux cannot represent in the uprobe PMU.
    pub fn usdt(&self) -> Result<Vec<UsdtSite<'data>>, Error> {
        let mut notes = None;
        let mut base = None;
        for section in self.elf.sections() {
            match section.name_bytes()? {
                b".note.stapsdt" => {
                    if section.kind() != SectionKind::Note || notes.replace(section).is_some() {
                        return Err(Error::Note("section"));
                    }
                }
                b".stapsdt.base" if base.replace(section.address()).is_some() => {
                    return Err(Error::Note("base section"));
                }
                _ => {}
            }
        }
        let Some(section) = notes else {
            return Ok(Vec::new());
        };
        let endian = self.elf.endianness();

        // Both ELF classes use the same three u32 fields for the note
        // header. Addresses in its descriptor use the file's pointer size.
        let notes = NoteIterator::<elf::FileHeader64<Endianness>>::new(
            endian,
            section.align(),
            section.data()?,
        )?;
        let mut sites = Vec::new();
        for note in notes {
            let note = note?;
            if note.name_bytes() != b"stapsdt\0" || note.n_type(endian) != 3 {
                return Err(Error::Note("owner or type"));
            }
            sites.push(self.descriptor(note.desc(), base)?);
        }
        sites.sort_unstable_by_key(|s| (s.offset, s.provider, s.name));
        for pair in sites.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if (a.offset, a.provider, a.name) == (b.offset, b.provider, b.name) {
                return Err(Error::Ambiguous(format!("{}:{}", a.provider, a.name)));
            }
        }
        Ok(sites)
    }

    /// Whether the code at an address of a file for 32-bit ARM is Thumb. The
    /// nearest symbol before it named `$a`, `$t` or `$d` says so. A stripped
    /// file has none of them.
    fn is_thumb(&self, address: u64) -> bool {
        self.elf
            .symbols()
            .filter(|symbol| symbol.address() <= address)
            .filter_map(|symbol| {
                let kind = symbol.name().ok()?.split('.').next()?;
                matches!(kind, "$a" | "$t" | "$d").then_some((symbol.address(), kind))
            })
            .max_by_key(|&(start, _)| start)
            .is_some_and(|(_, kind)| kind == "$t")
    }

    fn descriptor(
        &self,
        mut data: &'data [u8],
        base: Option<u64>,
    ) -> Result<UsdtSite<'data>, Error> {
        let mut address = || -> Result<u64, Error> {
            let width = if self.elf.is_64() { 8 } else { 4 };
            let (bytes, rest) = data.split_at_checked(width).ok_or(Error::Note("address"))?;
            data = rest;
            let mut word = [0; 8];
            if self.elf.is_little_endian() {
                word[..width].copy_from_slice(bytes);
                Ok(u64::from_le_bytes(word))
            } else {
                word[8 - width..].copy_from_slice(bytes);
                Ok(u64::from_be_bytes(word))
            }
        };
        let pc = address()?;
        let original_base = address()?;
        let counter = address()?;

        // A prelinker can move the code after the non-allocated note has
        // been emitted. The allocated base records that change in address.
        let delta = base
            .filter(|&b| b != 0 && original_base != 0)
            .map_or(0, |b| i128::from(b) - i128::from(original_base));
        let adjust = |value: u64| {
            u64::try_from(i128::from(value) + delta).map_err(|_| Error::Note("base correction"))
        };
        let site = adjust(pc)?;
        let offset = self.translate(site, false)?;
        let semaphore = if counter == 0 {
            None
        } else {
            let at = self.translate(adjust(counter)?, true)?;
            let value = u32::try_from(at)
                .ok()
                .and_then(NonZeroU32::new)
                .filter(|v| v.get() % 2 == 0)
                .ok_or(Error::Note("semaphore offset"))?;
            Some(value)
        };
        let mut strings = data.split(|&byte| byte == 0);
        let mut string = || {
            strings
                .next()
                .and_then(|s| std::str::from_utf8(s).ok())
                .ok_or(Error::Note("string"))
        };
        let provider = string()?;
        let name = string()?;
        let arguments = string()?;
        if provider.is_empty()
            || name.is_empty()
            || strings.next() != Some(&[][..])
            || strings.next().is_some()
        {
            return Err(Error::Note("descriptor strings"));
        }
        if self.elf.architecture() == Architecture::Arm && self.is_thumb(site) {
            return Err(Error::Compact(format!("{provider}:{name}")));
        }
        Ok(UsdtSite {
            provider,
            name,
            arguments,
            offset,
            semaphore,
        })
    }
}
