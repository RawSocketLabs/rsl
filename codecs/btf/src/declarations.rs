//! Named declarations from BTF v1. ELF symbol addresses belong to the caller.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Btf, Definition, Error, Type, check_query, unique};

/// A DATASEC record with its original location in the type table. The
/// section size and individual offsets may still need ELF relocation.
#[derive(Clone, Copy)]
pub struct DataSection<'a>(Definition<'a>);

/// A variable at its declared location in a BTF data section. An object
/// file may still need relocations before the offset is meaningful.
#[derive(Clone, Copy, Debug)]
pub struct Variable<'a> {
    /// Resolve with [`Btf::identifier_at`] for a bounded name lookup or
    /// [`Btf::string_at`] for unrestricted inspection of one name.
    pub name_offset: u32,

    /// Type after resolving typedefs and qualifiers on the variable.
    pub ty: Type<'a>,

    /// Byte offset as encoded, possibly a placeholder in a relocatable object.
    pub offset: u32,

    /// Byte count on the section entry, independent of the type's own size.
    pub size: u32,
}

/// One argument record of a function prototype. Zero type and name at
/// the end of a prototype encode the variadic marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameter {
    /// ID of the enclosing prototype.
    pub prototype: u32,

    /// Zero-based position, reset for each prototype.
    pub index: u32,

    /// Byte offset of the argument's name word from the start of the type table.
    pub type_offset: u32,

    /// Name in the original string table, possibly zero.
    pub name_offset: u32,

    /// Declared argument type before resolving qualifiers and typedefs.
    pub type_id: u32,
}

impl Btf<'_> {
    /// Walk all prototype arguments in type-table order, including unnamed
    /// parameters and variadic markers. A shared prototype is visited once.
    pub fn parameters(&self) -> impl Iterator<Item = Parameter> + '_ {
        self.definitions()
            .filter(|d| d.record.kind() == 13)
            .flat_map(|d| crate::Prototype(d).parameters())
    }

    /// Resolve a byte offset from accompanying metadata such as `.BTF.ext`.
    /// Returns `None` outside this string table. The offset may name a
    /// suffix and zero names the empty string.
    #[must_use]
    pub fn string_at(&self, offset: u32) -> Option<&[u8]> {
        self.suffix(offset)
            .filter(|suffix| !suffix.is_empty())
            .map(|_| self.name(offset))
    }

    /// Borrow an identifier, inspecting at most 513 bytes even if many
    /// records refer to the same long string.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] for an invalid offset or an empty string
    /// and [`Error::LimitExceeded`] for a name longer than 512 bytes.
    pub fn identifier_at(&self, offset: u32) -> Result<&[u8], Error> {
        let rest = self.suffix(offset).ok_or(Error::Missing)?;
        let end = rest
            .iter()
            .take(513)
            .position(|&b| b == 0)
            .ok_or(Error::LimitExceeded)?;
        if end == 0 {
            return Err(Error::Missing);
        }
        Ok(&rest[..end])
    }

    /// All data sections in ID order, including possible duplicate names.
    pub fn data_sections(&self) -> impl Iterator<Item = DataSection<'_>> {
        self.definitions()
            .filter(|d| d.record.kind() == 15)
            .map(DataSection)
    }

    /// Look up infrequently queried kinds without growing the layout indexes.
    fn declaration(&self, kind: u8, name: &str) -> Result<Definition<'_>, Error> {
        check_query(name)?;
        unique(
            self.definitions()
                .filter(|d| d.record.kind() == kind)
                .filter(|d| self.matches(d.record.name_offset(), name)),
        )
    }

    /// Local ID of exactly one function definition with this name.
    /// The ID names the function itself, separate from its prototype.
    ///
    /// # Errors
    ///
    /// Rejects missing, ambiguous or overlong names and a reference to a
    /// non-prototype. External declarations are excluded. This checks no
    /// parameter or calling convention.
    pub fn function_id(&self, name: &str) -> Result<u32, Error> {
        check_query(name)?;
        let d = unique(
            self.definitions()
                .filter(|d| d.record.kind() == 12 && d.record.count() != 2)
                .filter(|d| self.matches(d.record.name_offset(), name)),
        )?;
        if self.record(d.record.size_or_type()).kind() != 13 {
            return Err(Error::InvalidRecord(d.id));
        }
        Ok(d.id)
    }

    /// Local IDs of many function definitions in one pass over the type table,
    /// in the caller's order. Semantics match calling [`Self::function_id`]
    /// for each name.
    ///
    /// # Errors
    ///
    /// Rejects missing, ambiguous or overlong names and a reference to a
    /// non-prototype. External declarations are excluded.
    pub fn function_ids(&self, names: &[&str]) -> Result<Vec<u32>, Error> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        if names.len() == 1 {
            return Ok(vec![self.function_id(names[0])?]);
        }
        let mut queries = Vec::with_capacity(names.len());
        let mut first_mask = [0u64; 4];
        let mut max_len = 0usize;
        for (index, &name) in names.iter().enumerate() {
            check_query(name)?;
            let bytes = name.as_bytes();
            let first = bytes[0];
            first_mask[usize::from(first >> 6)] |= 1u64 << (first & 63);
            max_len = max_len.max(bytes.len());
            queries.push((bytes, index));
        }
        queries.sort_unstable_by_key(|&(bytes, _)| bytes);
        let mut unique_names: Vec<&[u8]> = Vec::with_capacity(queries.len());
        for &(bytes, _) in &queries {
            if unique_names.last() != Some(&bytes) {
                unique_names.push(bytes);
            }
        }
        let mut found = vec![None; unique_names.len()];
        for d in self
            .definitions()
            .filter(|d| d.record.kind() == 12 && d.record.count() != 2)
        {
            let Some(suffix) = self.suffix(d.record.name_offset()) else {
                continue;
            };
            let Some(&first) = suffix.first() else {
                continue;
            };
            if first == 0 || (first_mask[usize::from(first >> 6)] & (1u64 << (first & 63))) == 0 {
                continue;
            }
            let Some(len) = suffix.iter().take(max_len + 1).position(|&b| b == 0) else {
                continue;
            };
            let Ok(slot) = unique_names.binary_search(&&suffix[..len]) else {
                continue;
            };
            if found[slot].replace(d.id).is_some() {
                return Err(Error::Ambiguous);
            }
        }
        let mut ids = vec![0u32; names.len()];
        let mut slot = 0usize;
        let mut prev: Option<&[u8]> = None;
        for (bytes, index) in queries {
            if prev.is_some_and(|p| p != bytes) {
                slot += 1;
            }
            prev = Some(bytes);
            let id = found[slot].ok_or(Error::Missing)?;
            if self.record(self.record(id).size_or_type()).kind() != 13 {
                return Err(Error::InvalidRecord(id));
            }
            ids[index] = id;
        }
        Ok(ids)
    }

    /// Local ID of the typedef declaration itself, e.g. a kernel tracepoint
    /// typedef. Does not follow the alias.
    ///
    /// # Errors
    ///
    /// Rejects missing, ambiguous or overlong names.
    pub fn typedef_id(&self, name: &str) -> Result<u32, Error> {
        Ok(self.declaration(8, name)?.id)
    }

    /// Variables of one named DATASEC in declaration order. Each VAR is
    /// checked on demand, leaving other entries available after an error.
    ///
    /// ```
    /// use btf::{Btf, Error};
    /// fn show_maps(btf: &Btf<'_>) -> Result<(), Error> {
    ///     for entry in btf.variables_in(".maps")? {
    ///         let var = entry?;
    ///         let name = btf.identifier_at(var.name_offset)?;
    ///         println!("{name:?} has {} bytes", var.ty.size_bytes()?);
    ///     }
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects missing, ambiguous or overlong section names. Each item can
    /// fail if the entry does not name a variable or its type cannot be
    /// resolved. The caller must validate extents against the final image.
    pub fn variables_in(
        &self,
        name: &str,
    ) -> Result<impl ExactSizeIterator<Item = Result<Variable<'_>, Error>>, Error> {
        Ok(DataSection(self.declaration(15, name)?).variables())
    }
}

impl<'a> DataSection<'a> {
    /// Section name offset in the original string table.
    #[must_use]
    pub fn name_offset(self) -> u32 {
        self.0.record.name_offset()
    }

    /// Byte offset of the DATASEC record from the start of the type table,
    /// excluding the BTF header and its `type_off` adjustment.
    #[must_use]
    pub fn type_offset(self) -> u32 {
        self.0.btf.position(self.0.id)
    }

    /// Each variable with its unresolved placement, as in [`Btf::variables_in`].
    pub fn variables(self) -> impl ExactSizeIterator<Item = Result<Variable<'a>, Error>> {
        let btf = self.0.btf;
        self.0
            .record
            .entries(12)
            .chunks_exact(12)
            .map(move |entry| {
                let id = btf.order.word(entry);
                let var = btf.record(id);
                if var.kind() != 14 {
                    return Err(Error::TypeMismatch(id));
                }
                Ok(Variable {
                    name_offset: var.name_offset(),
                    ty: Type::variable(btf, var.size_or_type())?,
                    offset: btf.order.word(&entry[4..]),
                    size: btf.order.word(&entry[8..]),
                })
            })
    }
}
