//! Generate portable scalar selectors. Resolve the actual member positions
//! once per target, so a build-time reference is never an offset authority.

use super::{Error, Generator, Names, emit};
use crate::btf::{Btf, Member};

fn scalar(member: Member<'_>) -> Option<(&'static str, &'static str)> {
    macro_rules! match_type {
        ($($ty:ty),*) => {$(
            if member.integer::<$ty>().is_ok() {
                return Some((stringify!($ty), "integer"));
            }
            if member.enum_repr::<$ty>().is_ok() {
                return Some((stringify!($ty), "enum_repr"));
            }
        )*};
    }
    match_type!(u8, u16, u32, u64, u128, i8, i16, i32, i64, i128);
    None
}

impl Generator {
    /// Emit a `Fields` struct of typed BTF integer or enum fields and a
    /// `Fields::resolve` function. The reference selects representations,
    /// never byte offsets. Resolution against another BTF validates all
    /// representations again. Each name can be a dotted member path.
    ///
    /// # Errors
    ///
    /// Rejects empty selections, more than 256 paths, paths longer than
    /// 255 bytes or deeper than 16 levels, collisions, bitfields, missing
    /// types and fields other than whole integers or enum representations.
    pub fn fields(
        &self,
        reference: &Btf<'_>,
        owner: &str,
        paths: &[&str],
    ) -> Result<String, Error> {
        if owner.len() > 255 || paths.is_empty() || paths.len() > 256 {
            return Err(Error::Limit("field selection"));
        }
        let structure = reference.unique_struct(owner)?;
        let mut names = Names::default();
        let mut source = String::new();
        let mut init = String::new();
        let rt = &self.runtime;
        emit(
            &mut source,
            format_args!(
                "/// Fields resolved together from one target.\n#[derive(Clone, Copy, Debug)]\npub struct Fields {{\n"
            ),
        )?;
        for &path in paths {
            let name = names.insert(path)?;
            let mut segments = path.split('.');
            let first = segments.next().ok_or_else(|| Error::Name(path.into()))?;
            if first.is_empty() || path.ends_with('.') || path.contains("..") {
                return Err(Error::Name(path.into()));
            }
            let mut member = structure.member(first)?;
            emit(
                &mut init,
                format_args!("            field_{name}: owner.member({first:?})?"),
            )?;
            for (i, part) in segments.enumerate() {
                if i >= 15 {
                    return Err(Error::Limit("field depth"));
                }
                member = member.member(part)?;
                emit(&mut init, format_args!(".member({part:?})?"))?;
            }
            let (ty, method) = scalar(member).ok_or_else(|| Error::Field(path.into()))?;
            emit(
                &mut source,
                format_args!(
                    "    /// Checked native scalar.\n    pub field_{name}: {rt}::btf::Field<{ty}>,\n\n"
                ),
            )?;
            emit(&mut init, format_args!(".{method}::<{ty}>()?,\n"))?;
        }
        emit(
            &mut source,
            format_args!(
                r"}}
impl Fields {{
    /// Resolve each field on the supplied target, checking width and sign.
    pub fn resolve(target: &{rt}::btf::Btf<'_>) -> ::core::result::Result<Self, {rt}::btf::Error> {{
        let owner = target.unique_struct({owner:?})?;
        Ok(Self {{
{init}        }})
    }}
}}
"
            ),
        )?;
        Ok(source)
    }
}
