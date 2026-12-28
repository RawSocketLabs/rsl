//! What Linux finds in the type of a map value.

use std::collections::BTreeSet;

use btf::{Aggregate, Btf, Definition, Kind};

use crate::fields::{Field, FieldKind, Fields, Name};

/// The parts of a value type that belong to Linux. `None` for a type that
/// cannot be a value with such parts. What a list or a tree contains is not
/// part of the answer.
pub(crate) fn fields_of(btf: &Btf<'_>, id: u32) -> Option<Fields> {
    let value = btf.type_by_id(id).ok()?.aggregate()?;
    let mut fields = Fields::NONE;
    for member in value.members() {
        let member = member.ok()?;
        let mut field = if let Some(part) = member.ty().aggregate() {
            let mut kinds = FieldKind::ALL.into_iter().filter(|kind| !kind.is_pointer());
            let Some(kind) = kinds.find(|kind| kind.name().as_bytes() == part.name()) else {
                continue;
            };
            Field::new(0, kind)
        } else {
            let Some(field) = pointer(btf, member.type_id()) else {
                continue;
            };
            field
        };
        field.offset = member.byte_offset().ok()?;
        fields = fields.accept(field)?;
    }
    Some(fields)
}

/// Whether Linux would follow an address in a value of this type, or `true` if
/// that cannot be told. Unlike [`fields_of`] this looks at every member, as
/// deep as Linux and in whatever way another compiler describes it.
pub(crate) fn follows_addresses(btf: &Btf<'_>, id: u32) -> bool {
    has_user_pointer(btf, id).unwrap_or(true)
}

/// [`follows_addresses`], with an error for types that cannot be read.
fn has_user_pointer(btf: &Btf<'_>, id: u32) -> Result<bool, btf::Error> {
    let mut seen = BTreeSet::new();
    let mut open = vec![id];
    while let Some(id) = open.pop() {
        let ty = btf.type_by_id(id)?;
        if !seen.insert(ty.id()) {
            continue;
        }
        match ty.definition().map(Definition::kind) {
            Some(Kind::Array) => open.push(ty.array()?.0.id()),
            Some(Kind::Struct | Kind::Union) => {
                let members = ty.aggregate().into_iter().flat_map(Aggregate::members);
                for member in members {
                    open.push(member?.type_id());
                }
            }
            Some(Kind::Pointer) => {
                // Tags and qualifiers between the pointer and its target.
                let mut at = ty.definition().and_then(Definition::target_id);
                for _ in 0..32 {
                    let Some(id) = at.filter(|&id| id != 0) else {
                        break;
                    };
                    let step = btf.definition_by_id(id)?;
                    let tag = step.kind() == Kind::TypeTag;
                    if tag && btf.identifier_at(step.name_offset())? == b"uptr" {
                        return Ok(true);
                    }
                    at = step.target_id().filter(|_| step.kind() != Kind::Pointer);
                }
                if at.is_some_and(|id| id != 0) {
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// The kind and target of a pointer that Linux keeps in a map.
fn pointer(btf: &Btf<'_>, id: u32) -> Option<Field> {
    let pointer = btf.definition_by_id(id).ok()?;
    if pointer.kind() != Kind::Pointer {
        return None;
    }
    let tag = btf.definition_by_id(pointer.target_id()?).ok()?;
    if tag.kind() != Kind::TypeTag {
        return None;
    }
    let name = btf.identifier_at(tag.name_offset()).ok()?;
    let mut kinds = FieldKind::ALL.into_iter().filter(|kind| kind.is_pointer());
    let kind = kinds.find(|kind| kind.name().as_bytes() == name)?;
    let target = btf.type_by_id(tag.target_id()?).ok()?;
    let detail = if kind == FieldKind::UserPage {
        target.size_bytes().ok()?
    } else {
        0
    };
    Some(Field {
        offset: 0,
        kind,
        target: Name::read(target.aggregate()?.name())?,
        detail,
    })
}
