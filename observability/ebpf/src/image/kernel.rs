//! What a program asks of the target kernel: its functions, its variables,
//! and facts about its types.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::iter;
use std::num::NonZeroU32;

use btf::{Btf, Definition, EnumValue, Kind, Member, PointerSize, Type};

use super::Error;
use super::relocate::same_signature;
use crate::producer::kernel::question;

/// What compilers call the type that is as wide as an address.
const LONG: [&str; 2] = ["unsigned long", "long unsigned int"];

/// The definitions with wanted names, of a kernel and of some of its modules.
#[derive(Default)]
pub(super) struct Kernel<'a> {
    /// Searched in order, the kernel itself first. Empty without a target.
    scopes: Vec<Scope<'a>>,

    /// Size of an address in the kernel.
    address: u32,
}

/// The type information of a kernel or of one module.
struct Scope<'a> {
    /// Source of the definitions.
    types: &'a Btf<'a>,

    /// Definitions by name, of any kind.
    named: HashMap<&'a [u8], Vec<Definition<'a>>>,
}

/// A kernel function or variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Item {
    /// ID of the declaration in the type information that holds it.
    pub id: u32,

    /// Kernel object ID of a module's type information.
    pub module: Option<NonZeroU32>,
}

/// Turn a name that the kernel does not have into nothing.
fn known<T>(result: Result<T, btf::Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(found) => Ok(Some(found)),
        Err(btf::Error::Missing) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Take the answer that all candidates agree on.
fn agreed<T: PartialEq>(
    path: &str,
    answers: impl Iterator<Item = Result<Option<T>, Error>>,
) -> Result<Option<T>, Error> {
    let mut found = None;
    for answer in answers {
        let Some(answer) = answer? else {
            continue;
        };
        if found.as_ref().is_some_and(|other| *other != answer) {
            return Err(Error::Ambiguous(path.into()));
        }
        found = Some(answer);
    }
    Ok(found)
}

/// The name that some functions for programs had while the verifier filled in
/// one more argument at their end, which newer kernels leave out.
fn earlier(name: &str) -> Option<String> {
    name.starts_with("bpf_").then(|| format!("{name}_impl"))
}

fn is_type(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Struct | Kind::Union | Kind::Typedef | Kind::Enum | Kind::Integer | Kind::Float
    )
}

fn is_named_item(kind: Kind) -> bool {
    is_type(kind) || matches!(kind, Kind::Function | Kind::Variable)
}

impl<'a> Kernel<'a> {
    /// Find all definitions with the wanted names, in one pass over a kernel
    /// and then its modules. A module alone brings the kernel it extends.
    pub(super) fn new<'n>(
        target: Option<&'a Btf<'a>>,
        modules: &'a [Btf<'a>],
        wanted: impl Iterator<Item = &'n str>,
    ) -> Result<Self, Error> {
        let mut wanted: HashSet<Cow<'_, [u8]>> = wanted
            .flat_map(|name| {
                let earlier = earlier(name).map(|name| Cow::Owned(name.into_bytes()));
                iter::once(Cow::Borrowed(name.as_bytes())).chain(earlier)
            })
            .collect();
        if !wanted.is_empty() {
            wanted.extend(LONG.map(|name| Cow::Borrowed(name.as_bytes())));
        }
        let mut first_mask = [0u64; 4];
        for name in &wanted {
            if let Some(&first) = name.first() {
                first_mask[usize::from(first >> 6)] |= 1u64 << (first & 63);
            }
        }
        let base = target.and_then(Btf::base);
        let mut scopes = Vec::with_capacity(modules.len() + 2);
        for types in base.into_iter().chain(target).chain(modules) {
            let mut named: HashMap<_, Vec<_>> = HashMap::new();
            if !wanted.is_empty() {
                for definition in types.definitions() {
                    let offset = definition.name_offset();
                    if offset == 0 || !is_named_item(definition.kind()) {
                        continue;
                    }
                    // Names too long to ask for are nobody's.
                    let Ok(name) = types.identifier_at(offset) else {
                        continue;
                    };
                    let first = name[0];
                    if (first_mask[usize::from(first >> 6)] & (1u64 << (first & 63))) == 0 {
                        continue;
                    }
                    if wanted.contains(name) {
                        named.entry(name).or_default().push(definition);
                    }
                }
            }
            if named.values().any(|found| found.len() > 1024) {
                return Err(Error::Limit("definitions of one name"));
            }
            scopes.push(Scope { types, named });
        }
        let address = scopes.first().map_or(8, Scope::address);
        Ok(Self { scopes, address })
    }

    /// The only declaration of this kind in the first place that has one.
    fn item(&self, kind: Kind, name: &str) -> Result<Option<Item>, Error> {
        for scope in &self.scopes {
            let mut found = scope.named(name).filter(|d| d.kind() == kind);
            let Some(one) = found.next() else {
                continue;
            };
            if found.next().is_some() {
                return Err(Error::Ambiguous(name.into()));
            }
            let module = match scope.types.base() {
                Some(_) => Some(scope.types.object_id().ok_or_else(|| {
                    Error::Unsupported("module types without a kernel object ID".into())
                })?),
                None => None,
            };
            return Ok(Some(Item {
                id: one.id(),
                module,
            }));
        }
        Ok(None)
    }

    pub(super) fn function(&self, name: &str) -> Result<Option<Item>, Error> {
        if let Some(item) = self.item(Kind::Function, name)? {
            return Ok(Some(item));
        }
        earlier(name).map_or(Ok(None), |name| self.item(Kind::Function, &name))
    }

    /// Whether a function has the signature of the one with this ID among
    /// `types`.
    pub(super) fn has_signature(
        &self,
        item: Item,
        types: &Btf<'_>,
        own: u32,
    ) -> Result<bool, Error> {
        let holds = |scope: &&Scope<'_>| match item.module {
            Some(module) => scope.types.object_id() == Some(module),
            None => scope.types.base().is_none(),
        };
        let scope = self.scopes.iter().find(holds);
        let scope = scope.ok_or(Error::Invalid("module of a function"))?;
        same_signature((types, own), (scope.types, item.id))
    }

    pub(super) fn variable(&self, name: &str) -> Result<Option<Item>, Error> {
        self.item(Kind::Variable, name)
    }

    /// Require a target before looking for something that it may lack.
    pub(super) fn require(&self, name: &str) -> Result<(), Error> {
        if self.scopes.is_empty() {
            return Err(Error::Target(name.into()));
        }
        Ok(())
    }

    /// Whether there is a declaration of this kind.
    fn declares(&self, kind: Kind, name: &str) -> bool {
        self.scopes
            .iter()
            .flat_map(|scope| scope.named(name))
            .any(|d| d.kind() == kind)
    }

    /// Whether there is a type, or a member in any type of that name. Its
    /// layout does not matter.
    fn exists(&self, path: &str) -> Result<bool, Error> {
        let (name, members) = path.split_once('.').unwrap_or((path, ""));
        let types = self.scopes.iter().flat_map(|scope| scope.named(name));
        for definition in types.filter(|d| is_type(d.kind())) {
            if members.is_empty() || follow(definition.ty()?, members, path, |_| Ok(()))?.is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Offset and size of `type.member.member[3]`. A kernel has unrelated
    /// types of one name, so all those with the members have to agree.
    fn place(&self, path: &str) -> Result<Option<(u32, u32)>, Error> {
        let (name, members) = path.split_once('.').unwrap_or((path, ""));
        for scope in &self.scopes {
            let types = scope.named(name).filter(|d| is_type(d.kind()));
            let place = agreed(
                path,
                types.map(|d| place(d.ty()?, members, path, self.address)),
            )?;
            if place.is_some() {
                return Ok(place);
            }
        }
        Ok(None)
    }

    /// Value of `enum.NAME` as 64 bits, with its sign extended.
    fn constant(&self, path: &str) -> Result<Option<u64>, Error> {
        let (name, value) = path
            .split_once('.')
            .ok_or(Error::Invalid("enum value without a name"))?;
        for scope in &self.scopes {
            let enums = scope.named(name).filter(|d| d.kind() == Kind::Enum);
            let values = enums.map(|d| match d.ty()?.enumeration() {
                Some(found) => known(found.value(value)),
                None => Ok(None),
            });
            if let Some(value) = agreed(path, values)? {
                return Ok(Some(match value {
                    EnumValue::Signed(n) => u64::from_ne_bytes(n.to_ne_bytes()),
                    EnumValue::Unsigned(n) => n,
                }));
            }
        }
        Ok(None)
    }

    /// Number of a structure or union of the kernel itself.
    fn structure(&self, name: &str) -> Result<Option<u64>, Error> {
        let kernel = self.scopes.iter().find(|s| s.types.base().is_none());
        let mut found = kernel
            .into_iter()
            .flat_map(|scope| scope.named(name))
            .filter(|d| matches!(d.kind(), Kind::Struct | Kind::Union));
        let one = found.next().map(|d| u64::from(d.id()));
        if found.next().is_some() {
            return Err(Error::Ambiguous(name.into()));
        }
        Ok(one)
    }

    /// Write the answers into the section that asks, and report what the
    /// kernel lacks although the program checks for it.
    pub(super) fn answer<'q>(
        &self,
        questions: &[Question<'q>],
        section: &mut [u8],
    ) -> Result<Lacking<'q>, Error> {
        let mut lacking = Lacking::default();
        let mut write = |at: usize, answer: u64| {
            section[at..at + 8].copy_from_slice(&answer.to_ne_bytes());
        };
        for q in questions {
            if q.kind == question::LONG {
                // A 32-bit process can have a kernel of either kind.
                if size_of::<usize>() != 8 {
                    self.require(q.path)?;
                }
                write(q.at, self.address.into());
                continue;
            }
            self.require(q.path)?;
            let found = match q.kind {
                question::HAS_TYPE => self.exists(q.path)?,
                question::HAS_FUNCTION => self.function(q.path)?.is_some(),
                question::HAS_VARIABLE => self.declares(Kind::Variable, q.path),
                question::HAS_CONSTANT => self.constant(q.path)?.is_some(),
                question::OFFSET
                | question::ADDRESS
                | question::SIZE
                | question::CONSTANT
                | question::TYPE => continue,
                _ => return Err(Error::Invalid("question about the kernel")),
            };
            write(q.at, found.into());
            if !found {
                lacking.0.insert((q.kind, q.path));
            }
        }

        // An object asks for a common member at each of its uses.
        let mut places = BTreeMap::new();
        for q in questions {
            let (found, excused) = match q.kind {
                question::OFFSET | question::ADDRESS | question::SIZE => {
                    let place = match places.get(q.path) {
                        Some(&place) => place,
                        None => self.place(q.path)?,
                    };
                    places.insert(q.path, place);
                    let found = match place {
                        Some((_, size)) if q.kind == question::SIZE => Some(size.into()),
                        Some((offset, size))
                            if q.kind == question::ADDRESS && size == self.address =>
                        {
                            Some(offset.into())
                        }
                        Some((_, size)) if size != q.width || q.kind == question::ADDRESS => {
                            return Err(Error::FieldWidth {
                                field: q.path.into(),
                                kernel: size,
                                program: q.width,
                            });
                        }
                        Some((offset, _)) => Some(offset.into()),
                        None => None,
                    };
                    (found, lacking.member(q.path))
                }
                question::CONSTANT => (self.constant(q.path)?, lacking.constant(q.path)),
                question::TYPE => (self.structure(q.path)?, lacking.member(q.path)),
                _ => continue,
            };
            let answer = match found {
                Some(answer) => answer,
                None if excused => question::ABSENT,
                None => return Err(Error::Absent(q.path.into())),
            };
            write(q.at, answer);
        }
        Ok(lacking)
    }
}

/// Size of an address of a kernel with these types.
pub(super) fn address_size(target: &Btf<'_>) -> u32 {
    let types = target.base().unwrap_or(target);
    let long = |definition: &Definition<'_>| {
        let name = types.identifier_at(definition.name_offset());
        name.is_ok_and(|name| LONG.iter().any(|long| long.as_bytes() == name))
    };
    address(types, types.definitions().filter(long))
}

/// Size of an address: what the caller said, or that of one of these types
/// called `long`. BPF itself has eight bytes, so take that for a kernel
/// without either.
fn address<'a>(types: &Btf<'_>, mut long: impl Iterator<Item = Definition<'a>>) -> u32 {
    match types.pointer_size() {
        Some(PointerSize::Bits32) => 4,
        Some(PointerSize::Bits64) => 8,
        None => long
            .find_map(|d| {
                let number = d.kind() == Kind::Integer;
                d.ty().ok()?.size_bytes().ok().filter(|_| number)
            })
            .unwrap_or(8),
    }
}

impl<'a> Scope<'a> {
    fn address(&self) -> u32 {
        address(self.types, LONG.iter().flat_map(|name| self.named(name)))
    }

    fn named(&self, name: &str) -> impl Iterator<Item = Definition<'a>> {
        self.named
            .get(name.as_bytes())
            .into_iter()
            .flatten()
            .copied()
    }
}

/// One step on the way to a member.
enum Step<'a> {
    /// Into a member of a structure or union.
    Member(Member<'a>),

    /// To an element of this type in an array.
    Element(Type<'a>, u32),
}

/// Follow members from a type to the type of the last one.
fn follow<'a>(
    mut ty: Type<'a>,
    members: &str,
    path: &str,
    mut visit: impl FnMut(Step<'a>) -> Result<(), Error>,
) -> Result<Option<Type<'a>>, Error> {
    let invalid = || Error::Unsupported(format!("the kernel type path {path}"));
    for step in members.split('.').filter(|step| !step.is_empty()) {
        let (name, mut indices) = step.split_at(step.find('[').unwrap_or(step.len()));
        let Some(aggregate) = ty.aggregate() else {
            return Ok(None);
        };
        let Some(member) = known(aggregate.member(name))? else {
            return Ok(None);
        };
        visit(Step::Member(member))?;
        ty = member.ty();
        while let Some(rest) = indices.strip_prefix('[') {
            let (index, rest) = rest.split_once(']').ok_or_else(invalid)?;
            let index: u32 = index.trim().parse().map_err(|_| invalid())?;
            if ty.definition().is_none_or(|d| d.kind() != Kind::Array) {
                return Ok(None);
            }
            let (element, count) = ty.array()?;

            // A flexible array has no length of its own.
            if count != 0 && index >= count {
                return Ok(None);
            }
            visit(Step::Element(element, index))?;
            ty = element;
            indices = rest;
        }
        if !indices.is_empty() {
            return Err(invalid());
        }
    }
    Ok(Some(ty))
}

/// Offset and size of a member at the end of a path.
fn place(
    ty: Type<'_>,
    members: &str,
    path: &str,
    address: u32,
) -> Result<Option<(u32, u32)>, Error> {
    let too_far = || Error::Unsupported(format!("the offset of {path}"));
    let mut offset = 0u32;
    let last = follow(ty, members, path, |step| {
        let distance = match step {
            Step::Member(member) => match member.byte_offset() {
                Err(btf::Error::Bitfield) => {
                    return Err(Error::Unsupported(format!("the bit field {path}")));
                }
                offset => offset?,
            },
            Step::Element(ty, index) => {
                index.checked_mul(size(ty, address)?).ok_or_else(too_far)?
            }
        };
        offset = offset.checked_add(distance).ok_or_else(too_far)?;
        Ok(())
    })?;
    last.map(|ty| Ok((offset, size(ty, address)?))).transpose()
}

/// Size of a type, zero for a flexible array. `address` is that of a pointer.
fn size(ty: Type<'_>, address: u32) -> Result<u32, Error> {
    match ty.size_bytes() {
        Err(btf::Error::UnknownPointerSize) => match ty.array() {
            Ok((element, count)) => size(element, address)?
                .checked_mul(count)
                .ok_or(Error::Limit("size of a kernel type")),
            Err(_) => Ok(address),
        },
        size => Ok(size?),
    }
}

/// One question in the read-only data of an object. The answer takes the
/// place of the first word. See [`question`] for the layout.
pub(super) struct Question<'a> {
    /// Position of the answer.
    at: usize,

    /// What to find out.
    kind: u32,

    /// Bytes that the program reads of a field, zero for any other question.
    width: u32,

    /// Path of a type, a member, a function or an enum value.
    path: &'a str,
}

impl<'a> Question<'a> {
    /// The name to look for among the definitions.
    pub(super) fn name(&self) -> &'a str {
        self.path
            .split_once('.')
            .map_or(self.path, |(name, _)| name)
    }
}

/// Read the questions of a section.
pub(super) fn questions(section: &[u8]) -> Result<Vec<Question<'_>>, Error> {
    let invalid = || Error::Invalid("question about the kernel");
    let mut found = Vec::new();
    let mut at = 0;
    while at < section.len() {
        let (head, rest) = section[at..]
            .split_first_chunk::<20>()
            .ok_or_else(invalid)?;
        let word = |i: usize| u32::from_ne_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        let len = word(16) as usize;
        let path = rest.get(..len).ok_or_else(invalid)?;
        let path = std::str::from_utf8(path).map_err(|_| invalid())?;
        if path.is_empty() || len > 512 {
            return Err(invalid());
        }
        if found.len() >= 4096 {
            return Err(Error::Limit("questions about the kernel"));
        }
        found.push(Question {
            at,
            kind: word(8),
            width: word(12),
            path,
        });
        at += (20 + len).next_multiple_of(8);
    }
    Ok(found)
}

/// What the kernel lacks and the program checks for, as the kind of the check
/// and the path.
#[derive(Default)]
pub(super) struct Lacking<'a>(HashSet<(u32, &'a str)>);

impl Lacking<'_> {
    pub(super) fn function(&self, name: &str) -> bool {
        self.0.contains(&(question::HAS_FUNCTION, name))
    }

    pub(super) fn variable(&self, name: &str) -> bool {
        self.0.contains(&(question::HAS_VARIABLE, name))
    }

    fn constant(&self, path: &str) -> bool {
        self.0.contains(&(question::HAS_CONSTANT, path))
    }

    /// A type that is not there has no members either.
    fn member(&self, path: &str) -> bool {
        path.match_indices(['.', '['])
            .map(|(end, _)| &path[..end])
            .chain(iter::once(path))
            .any(|path| self.0.contains(&(question::HAS_TYPE, path)))
    }
}
