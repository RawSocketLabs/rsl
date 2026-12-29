//! Structures of kernel callbacks: what an object declares, and the bytes
//! that a certain kernel expects for it.

use std::collections::BTreeMap;

use btf::{Aggregate, Btf, Member};

use super::Error;
use super::kernel::address_size;
use crate::structure::{FUNCTION, INTEGER, TEXT};

/// Largest value that Linux could want. The largest known one is below 1 KiB.
const MAX_VALUE: u32 = 64 << 10;

/// What a program object puts into one member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    /// A `struct_ops` program of the same object.
    Function(String),

    /// A number or a flag. It has to fit into the kernel's member.
    Integer(i128),

    /// Text for an array of characters, without a NUL.
    Text(Vec<u8>),
}

/// Callbacks and settings that the kernel takes together, such as a TCP
/// congestion algorithm. Members that are absent here stay zero.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Structure {
    /// The kernel's structure, such as `tcp_congestion_ops`.
    pub kind: String,

    /// Values by the name of the member.
    pub members: BTreeMap<String, Value>,
}

/// Position of a program in the value.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Callback<'a> {
    /// Program in the object.
    pub program: &'a str,

    /// Index of the member, which tells the verifier the prototype.
    pub index: u32,

    /// Where the kernel looks for the descriptor of the program.
    pub offset: usize,
}

/// A structure as one kernel wants it.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Layout<'a> {
    /// Type of the structure with the callbacks.
    pub structure: u32,

    /// Type of the map's value, which contains the structure.
    pub value: u32,

    /// The value without its programs.
    pub bytes: Vec<u8>,

    /// The programs.
    pub callbacks: Vec<Callback<'a>>,

    /// Size of an address, and so of a member for a program.
    address: usize,
}

impl Layout<'_> {
    /// Name the program for a callback by its descriptor.
    #[cfg_attr(not(any(feature = "loader", test)), expect(dead_code))]
    pub(crate) fn fill(&mut self, offset: usize, descriptor: u32) {
        let place = &mut self.bytes[offset..offset + self.address];
        if self.address == 4 {
            place.copy_from_slice(&descriptor.to_ne_bytes());
        } else {
            place.copy_from_slice(&u64::from(descriptor).to_ne_bytes());
        }
    }
}

/// Unread rest of a record.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let (first, rest) = self
            .0
            .split_at_checked(count)
            .ok_or(Error::Invalid("short structure of callbacks"))?;
        self.0 = rest;
        Ok(first)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let bytes = self.take(N)?.try_into();
        Ok(bytes.expect("invariant: take returns N bytes"))
    }

    /// A name with its length in front.
    fn name(&mut self) -> Result<String, Error> {
        let [length] = self.array()?;
        let name = std::str::from_utf8(self.take(length.into())?)
            .ok()
            .filter(|name| !name.is_empty() && !name.contains('\0'))
            .ok_or(Error::Invalid("name in a structure of callbacks"))?;
        Ok(name.into())
    }
}

impl Structure {
    /// Decode the record that the producer wrote.
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader(bytes);
        let kind = reader.name()?;

        // Generated bindings repeat this name in their documentation.
        if !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::Invalid("kind of a structure of callbacks"));
        }
        let mut members = BTreeMap::new();
        while !reader.0.is_empty() {
            let [tag] = reader.array()?;
            let name = reader.name()?;
            let value = match tag {
                FUNCTION => Value::Function(reader.name()?),
                INTEGER => Value::Integer(i128::from_le_bytes(reader.array()?)),
                TEXT => {
                    let length = u16::from_le_bytes(reader.array()?);
                    Value::Text(reader.take(length.into())?.to_vec())
                }
                _ => return Err(Error::Invalid("member of a structure of callbacks")),
            };
            if members.insert(name, value).is_some() {
                return Err(Error::Invalid("member that is set twice"));
            }
        }
        Ok(Self { kind, members })
    }

    /// Programs that the structure needs.
    pub fn functions(&self) -> impl Iterator<Item = &str> {
        self.members.values().filter_map(|value| match value {
            Value::Function(name) => Some(name.as_str()),
            _ => None,
        })
    }

    /// Arrange the members for a kernel.
    #[cfg_attr(not(any(feature = "loader", test)), expect(dead_code))]
    pub(crate) fn layout(&self, target: &Btf<'_>) -> Result<Layout<'_>, Error> {
        // The kernel wraps every structure that a program can fill in.
        let wrapper = format!("bpf_struct_ops_{}", self.kind);
        let value = match target.unique_struct(&wrapper) {
            Err(btf::Error::Missing) => {
                return Err(Error::Absent(format!("struct_ops {}", self.kind)));
            }
            value => value?,
        };
        let data = value.member("data")?;
        let start = data.byte_offset()?;
        let structure = data
            .aggregate()
            .ok_or(Error::Invalid("kernel value of callbacks"))?;
        if value.size_bytes() > MAX_VALUE {
            return Err(Error::Limit("structure of callbacks"));
        }
        let mut layout = Layout {
            structure: structure.id(),
            value: value.id(),
            bytes: vec![0; value.size_bytes() as usize],
            callbacks: Vec::new(),
            address: address_size(target) as usize,
        };
        for (name, value) in &self.members {
            let (index, member) = find(structure, name)?
                .ok_or_else(|| Error::Absent(format!("{}.{name}", self.kind)))?;
            let wrong = |what: &str| {
                let kind = &self.kind;
                Error::Unsupported(format!("{what} for the member {kind}.{name}"))
            };
            if member.bitfield_size().is_some() {
                return Err(wrong("a value of a few bits"));
            }
            let offset = start as usize + member.byte_offset()? as usize;
            if is_callback(member) != matches!(value, Value::Function(_)) {
                return Err(wrong(match value {
                    Value::Function(_) => "a function",
                    _ => "a value that is no function",
                }));
            }
            let bytes = match value {
                Value::Function(program) => {
                    layout.callbacks.push(Callback {
                        program,
                        index,
                        offset,
                    });
                    continue;
                }
                Value::Integer(number) => {
                    let size = member.ty().size_bytes().ok();
                    let size = size.filter(|_| is_number(member));
                    size.and_then(|size| integer(*number, size))
                        .ok_or_else(|| wrong(&format!("the number {number}")))?
                }
                Value::Text(text) => {
                    let room = member.ty().array().ok().filter(|(element, _)| {
                        element.size_bytes().is_ok_and(|size| size == 1) && !text.contains(&0)
                    });

                    // The kernel reads up to a NUL.
                    if room.is_none_or(|(_, room)| text.len() >= room as usize) {
                        return Err(wrong("this text"));
                    }
                    text.clone()
                }
            };
            layout
                .bytes
                .get_mut(offset..offset + bytes.len())
                .ok_or(Error::Invalid("kernel value of callbacks"))?
                .copy_from_slice(&bytes);
        }

        // The loader writes that many bytes for each program.
        let inside =
            |callback: &Callback<'_>| callback.offset + layout.address <= layout.bytes.len();
        if !layout.callbacks.iter().all(inside) {
            return Err(Error::Invalid("kernel value of callbacks"));
        }
        Ok(layout)
    }
}

/// The member with this name and its position among all members.
fn find<'a>(structure: Aggregate<'a>, name: &str) -> Result<Option<(u32, Member<'a>)>, Error> {
    for (index, member) in (0..).zip(structure.members()) {
        let member = member?;
        if member.name() == name.as_bytes() {
            return Ok(Some((index, member)));
        }
    }
    Ok(None)
}

/// Is this a pointer to a function?
fn is_callback(member: Member<'_>) -> bool {
    let target = member.ty().pointee();
    target.is_ok_and(|target| target.prototype().is_some())
}

/// Is this neither a pointer nor something with parts?
fn is_number(member: Member<'_>) -> bool {
    let ty = member.ty();
    ty.aggregate().is_none() && ty.array().is_err() && ty.pointee().is_err()
}

/// The number in this many bytes, if it fits with or without a sign.
fn integer(number: i128, size: u32) -> Option<Vec<u8>> {
    if !matches!(size, 1 | 2 | 4 | 8) {
        return None;
    }
    let bits = size * 8;
    let fits = (-(1i128 << (bits - 1))..1i128 << bits).contains(&number);
    let mut bytes = number.to_le_bytes()[..size as usize].to_vec();
    if cfg!(target_endian = "big") {
        bytes.reverse();
    }
    fits.then_some(bytes)
}

#[cfg(test)]
mod tests {
    use btf::PointerSize;

    use super::*;

    fn number(value: i128) -> Value {
        Value::Integer(value)
    }

    fn structure<const N: usize>(members: [(&str, Value); N]) -> Structure {
        let members = members.map(|(name, value)| (name.to_owned(), value));
        Structure {
            kind: "ops".into(),
            members: members.into(),
        }
    }

    /// Type information with `struct ops` as type 7 and its value as type 8.
    fn kernel() -> Vec<u8> {
        const NAMES: &str = "\0ops\0bpf_struct_ops_ops\0state\0data\0run\0limit\0name\0list\0bit";
        let name = |name: &str| {
            let at = NAMES.split('\0').position(|n| n == name).unwrap();
            let before = NAMES.split('\0').take(at).map(|n| n.len() + 1);
            u32::try_from(before.sum::<usize>()).unwrap()
        };
        let structure = |id, members: u32, size| [name(id), 1 << 31 | 4 << 24 | members, size];
        let records: Vec<u32> = [
            // An int, a char, a function and a pointer to it.
            &[1, 1 << 24, 4, 1 << 24 | 32][..],
            &[1, 1 << 24, 1, 1 << 24 | 8],
            &[0, 13 << 24, 0],
            &[0, 2 << 24, 3],
            // Eight characters, and two ints.
            &[0, 3 << 24, 0, 2, 1, 8],
            &[0, 3 << 24, 0, 1, 1, 2],
            &structure("ops", 5, 40),
            &[name("limit"), 1, 0],
            &[name("run"), 4, 64],
            &[name("name"), 5, 128],
            &[name("list"), 6, 192],
            &[name("bit"), 1, 1 << 24 | 256],
            &structure("bpf_struct_ops_ops", 2, 104),
            &[name("state"), 1, 0],
            &[name("data"), 7, 512],
        ]
        .concat();
        let records: Vec<u8> = records.iter().flat_map(|n| n.to_ne_bytes()).collect();
        let sizes = [24, 0, records.len(), records.len(), NAMES.len() + 1];
        let mut bytes = [0xeb9fu16.to_ne_bytes(), [1, 0]].concat();
        for size in sizes {
            bytes.extend(u32::try_from(size).unwrap().to_ne_bytes());
        }
        [bytes, records, NAMES.into(), vec![0]].concat()
    }

    #[test]
    fn a_record_is_read_whole() {
        let mut record = b"\x03ops\x01\x03run\x05start\x03\x04name\x02\0ab\x02\x05limit".to_vec();
        record.extend((-2i128).to_le_bytes());
        let expected = structure([
            ("run", Value::Function("start".into())),
            ("name", Value::Text(b"ab".into())),
            ("limit", number(-2)),
        ]);
        assert_eq!(Structure::parse(&record).unwrap(), expected);
        assert_eq!(expected.functions().collect::<Vec<_>>(), ["start"]);

        // Any other length ends inside of something, except between members.
        let whole = [4, 15, 25];
        for length in 0..record.len() {
            let parsed = Structure::parse(&record[..length]);
            assert_eq!(parsed.is_ok(), whole.contains(&length), "{length}");
        }
        for wrong in [
            &b"\0"[..],
            b"\x01\xff",
            b"\x01\0",
            b"\x01o\x04\x01a",
            b"\x01o\x03\x01a\0\0\x03\x01a\0\0",
        ] {
            assert!(Structure::parse(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn values_go_where_the_kernel_looks_for_them() {
        let bytes = kernel();
        let kernel = Btf::parse(&bytes).unwrap();
        let declared = structure([
            ("run", Value::Function("start".into())),
            ("name", Value::Text(b"1234567".into())),
            ("limit", number(-2)),
        ]);
        let layout = declared.layout(&kernel).unwrap();
        let mut value = vec![0; 104];
        value[64..68].copy_from_slice(&(-2i32).to_ne_bytes());
        value[80..87].copy_from_slice(b"1234567");
        let start = Callback {
            program: "start",
            index: 1,
            offset: 72,
        };
        let expected = Layout {
            structure: 7,
            value: 8,
            bytes: value,
            callbacks: vec![start],
            address: 8,
        };
        assert_eq!(layout, expected);
    }

    #[test]
    fn a_callback_is_as_wide_as_an_address_of_the_kernel() {
        let declared = structure([("run", Value::Function("start".into()))]);
        let bytes = kernel();
        for (width, size) in [(PointerSize::Bits32, 4), (PointerSize::Bits64, 8)] {
            let kernel = Btf::parse(&bytes).unwrap().with_pointer_size(width);
            let mut layout = declared.layout(&kernel).unwrap();
            layout.bytes.fill(0xff);
            layout.fill(72, 9);
            let written = if size == 4 {
                9u32.to_ne_bytes().to_vec()
            } else {
                9u64.to_ne_bytes().to_vec()
            };
            assert_eq!(layout.bytes[72..72 + size], written);
            let rest = [&layout.bytes[..72], &layout.bytes[72 + size..]].concat();
            assert!(rest.iter().all(|&byte| byte == 0xff), "{size}");
        }
    }

    #[test]
    fn values_have_to_fit_their_members() {
        let bytes = kernel();
        let kernel = Btf::parse(&bytes).unwrap();
        for fits in [i32::MIN.into(), u32::MAX.into()] {
            let limit = structure([("limit", number(fits))]);
            assert!(limit.layout(&kernel).is_ok(), "{fits}");
        }
        for (member, value) in [
            ("limit", number(i128::from(i32::MIN) - 1)),
            ("limit", number(i128::from(u32::MAX) + 1)),
            ("limit", Value::Text(b"1".into())),
            ("limit", Value::Function("start".into())),
            ("run", number(0)),
            ("run", Value::Text(Vec::new())),
            ("name", number(0)),
            ("name", Value::Text(b"12345678".into())),
            ("name", Value::Text(b"a\0".into())),
            ("list", Value::Text(b"1".into())),
            ("list", number(0)),
            ("bit", number(1)),
        ] {
            let declared = structure([(member, value.clone())]);
            let result = declared.layout(&kernel);
            assert!(
                matches!(result, Err(Error::Unsupported(_))),
                "{member} {value:?}"
            );
        }
    }

    #[test]
    fn what_a_kernel_lacks_is_named() {
        let bytes = kernel();
        let kernel = Btf::parse(&bytes).unwrap();
        let member = structure([("stop", number(0))]);
        assert!(matches!(member.layout(&kernel), Err(Error::Absent(name)) if name == "ops.stop"));
        let kind = Structure {
            kind: "other".into(),
            members: BTreeMap::new(),
        };
        assert!(
            matches!(kind.layout(&kernel), Err(Error::Absent(name)) if name == "struct_ops other")
        );
    }
}
