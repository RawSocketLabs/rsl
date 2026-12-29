//! Offline symbolization of frames in an application-owned executable.

use super::{Error, Executable};
use crate::stack::Frame;
use object::{Object, ObjectSymbol, SymbolFlags, SymbolKind, elf};

/// A file-backed function and the offset from its start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Location<'data> {
    /// Exact ELF spelling without demangling.
    pub name: &'data str,

    /// Byte displacement within the function.
    pub displacement: u64,
}

/// One sized direct function, addressed by file offset.
struct Function<'data> {
    /// ELF name borrowed from the string table.
    name: &'data str,

    /// First executable byte.
    start: u64,

    /// Exclusive file offset checked against the containing load.
    end: u64,

    /// Furthest exclusive end among this entry and all earlier starts.
    prefix_end: u64,
}

/// A reusable function index for one ELF. Resolve build-ID frames
/// immediately. For IPs in a particular mapping, supply a known runtime
/// address with [`Self::with_anchor`] first.
pub struct Symbols<'elf, 'data> {
    /// Load mappings used to convert IPs to file offsets.
    executable: &'elf Executable<'data>,

    /// Exact address difference between this runtime mapping and its ELF.
    bias: Option<i128>,

    /// Padded build ID, absent for missing or oversized identifiers.
    id: Option<[u8; 20]>,

    /// Checked file ranges ordered by function start.
    functions: Vec<Function<'data>>,
}

impl<'data> Executable<'data> {
    /// Index sized direct functions from the ordinary and dynamic symbol
    /// tables. Unsized labels, resolvers and names outside UTF-8 are
    /// omitted. A stripped file can yield an empty index.
    ///
    /// # Errors
    ///
    /// Reports corrupt symbol metadata or a malformed build-ID note.
    pub fn symbols(&self) -> Result<Symbols<'_, 'data>, Error> {
        let id = self
            .elf
            .build_id()?
            .filter(|id| !id.is_empty() && id.len() <= 20)
            .map(|id| {
                let mut padded = [0; 20];
                padded[..id.len()].copy_from_slice(id);
                padded
            });
        let mut functions = Vec::new();
        for symbol in self.elf.symbols().chain(self.elf.dynamic_symbols()) {
            if symbol.kind() != SymbolKind::Text
                || !symbol.is_definition()
                || symbol.size() == 0
                || !matches!(symbol.flags(), SymbolFlags::Elf { st_info, .. } if st_info & 15 == elf::STT_FUNC)
            {
                continue;
            }
            let Ok(name) = core::str::from_utf8(symbol.name_bytes()?) else {
                continue;
            };
            let Ok(start) = self.translate(symbol.address(), false) else {
                continue;
            };
            let Some(last) = symbol.address().checked_add(symbol.size() - 1) else {
                continue;
            };
            let Some(end) = start.checked_add(symbol.size()) else {
                continue;
            };
            if name.is_empty() || self.translate(last, false).ok() != Some(end - 1) {
                continue;
            }
            functions.push(Function {
                name,
                start,
                end,
                prefix_end: end,
            });
        }

        // Equal starts prefer the largest extent, then the first alias
        // alphabetically. Never attribute a gap to its nearest neighbour.
        functions.sort_unstable_by_key(|f| (f.start, f.end, core::cmp::Reverse(f.name)));
        let mut furthest = 0;
        for function in &mut functions {
            furthest = furthest.max(function.end);
            function.prefix_end = furthest;
        }
        Ok(Symbols {
            executable: self,
            bias: None,
            id,
            functions,
        })
    }
}

impl<'data> Symbols<'_, 'data> {
    /// Calibrate **one** live mapping from an exact function entry.
    /// Supply the implementation's address, never a PLT stub. Rebuild
    /// the index when the mapping or executable changes.
    ///
    /// # Errors
    ///
    /// Rejects missing, ambiguous, indirect or non-executable anchors.
    pub fn with_anchor(mut self, name: &str, address: u64) -> Result<Self, Error> {
        let entry = self.executable.function_symbol(name)?.address;
        self.executable.translate(entry, false)?;
        self.bias = Some(i128::from(address) - i128::from(entry));
        Ok(self)
    }

    /// Resolve a frame to the closest preceding sized function covering
    /// its file offset. Returns `None` for a different build ID, missing
    /// mapping, unsized symbol, unmapped address or gap. No stack walking,
    /// demangling, inline expansion or return-address adjustment is done.
    #[must_use]
    pub fn resolve(&self, frame: Frame) -> Option<Location<'data>> {
        let file = match frame {
            Frame::BuildId { id, offset } if self.id == Some(id) => offset,
            Frame::BuildId { .. } => return None,
            Frame::Ip(ip) => {
                let address = u64::try_from(i128::from(ip) - self.bias?).ok()?;
                self.executable.translate(address, false).ok()?
            }
        };
        let index = self.functions.partition_point(|s| s.start <= file);
        // An inner function may have ended while an enclosing one is
        // still live. Stop as soon as no earlier extent could cover file.
        let function = self.functions[..index]
            .iter()
            .rev()
            .take_while(|s| s.prefix_end > file)
            .find(|s| s.end > file)?;
        Some(Location {
            name: function.name,
            displacement: file - function.start,
        })
    }
}
