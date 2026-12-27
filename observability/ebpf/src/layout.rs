//! Resolve fixed field groups against the borrowed RSL BTF reader.
//!
//! Lookup results, including failures, are cached by struct name. A group
//! produces all of its bindings or one precise error. Other groups can
//! continue using the same resolver. The resulting offsets borrow only
//! names from the request, never the BTF input.
//!
//! ```
//! use rsl_ebpf::{btf::{Btf, Error}, layout::{Rejected, Resolver}};
//! fn scheduler(btf: &Btf<'_>) -> Result<[(&'static str, u32); 2], Rejected<'static, Error>> {
//!     let mut types = Resolver::new(btf);
//!     types.checked([
//!         ("OFF_PID", "task_struct", "pid"),
//!         ("OFF_TGID", "task_struct", "tgid"),
//!     ], |_, member| member.integer::<i32>().map(|_| ()))
//! }
//! ```

use crate::btf::{Aggregate, Btf, Error, Member};
use core::fmt;

/// Global name, owner struct, and member, in that order.
pub type Binding<'a> = (&'a str, &'a str, &'a str);

/// The first binding that failed in a required or optional group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected<'a, E> {
    /// Original request, including the global to be patched.
    pub binding: Binding<'a>,

    /// Reader or caller-supplied validation error.
    pub cause: E,
}

impl<E: fmt::Display> fmt::Display for Rejected<'_, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (global, owner, field) = self.binding;
        write!(
            f,
            "cannot bind {global} to {owner}.{field} ({})",
            self.cause
        )
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Rejected<'_, E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        Some(&self.cause)
    }
}

type Owner<'btf, 'name> = (&'name str, Result<Aggregate<'btf>, Error>);

/// Allocation-free lookup cache shared across groups. The first 32 owner
/// names are cached. Further owners use the BTF index directly.
pub struct Resolver<'btf, 'name> {
    /// Indexed type information shared across all bindings.
    btf: &'btf Btf<'btf>,

    /// First distinct struct names and their lookup results, including errors.
    owners: [Option<Owner<'btf, 'name>>; 32],
}

impl<'btf, 'name> Resolver<'btf, 'name> {
    /// Borrow an already parsed and indexed BTF section.
    #[must_use]
    pub fn new(btf: &'btf Btf<'btf>) -> Self {
        Self {
            btf,
            owners: [None; 32],
        }
    }

    /// Resolve an unambiguous owner once, retaining a failure just like a hit.
    ///
    /// # Errors
    ///
    /// Returns the BTF lookup error if no unique struct has this name.
    pub fn unique_struct(&mut self, name: &'name str) -> Result<Aggregate<'btf>, Error> {
        for slot in &mut self.owners {
            match *slot {
                Some((cached, result)) if cached == name => return result,
                Some(_) => {}
                None => {
                    let result = self.btf.unique_struct(name);
                    *slot = Some((name, result));
                    return result;
                }
            }
        }
        self.btf.unique_struct(name)
    }

    /// Resolve a struct member with its type and target byte order intact.
    ///
    /// # Errors
    ///
    /// Fails when the struct or the requested member cannot be resolved unambiguously.
    pub fn member(&mut self, owner: &'name str, field: &str) -> Result<Member<'btf>, Error> {
        self.unique_struct(owner)?.member(field)
    }

    /// Resolve a fixed group without imposing any policy beyond ordinary
    /// byte addressability. Zero is a valid offset.
    ///
    /// # Errors
    ///
    /// Returns the first rejected binding if lookup fails or a member lacks a byte
    /// offset.
    pub fn offsets<const N: usize>(
        &mut self,
        fields: [Binding<'name>; N],
    ) -> Result<[(&'name str, u32); N], Rejected<'name, Error>> {
        self.checked(fields, |_, _| Ok(()))
    }

    /// Validate each member before admitting the group. The callback may
    /// inspect nested types, enums, pointer targets or integer widths.
    /// Feed a successful result directly to [`crate::globals::Globals::extend`].
    ///
    /// # Errors
    ///
    /// Returns the first binding rejected by lookup, byte addressing or the validation
    /// callback. No partial group is returned.
    pub fn checked<E: From<Error>, const N: usize>(
        &mut self,
        fields: [Binding<'name>; N],
        mut validate: impl FnMut(&'name str, Member<'btf>) -> Result<(), E>,
    ) -> Result<[(&'name str, u32); N], Rejected<'name, E>> {
        let mut resolved = [("", 0); N];
        for (out, binding @ (global, owner, field)) in resolved.iter_mut().zip(fields) {
            let offset = self
                .member(owner, field)
                .map_err(E::from)
                .and_then(|member| {
                    let offset = member.byte_offset()?;
                    validate(global, member)?;
                    Ok(offset)
                })
                .map_err(|cause| Rejected { binding, cause })?;
            *out = (global, offset);
        }
        Ok(resolved)
    }
}
