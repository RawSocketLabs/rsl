# Borrowed BTF layouts

`btf` is an unpublished, dependency-free `no_std + alloc` reader for standalone
Linux BPF Type Format sections. The caller provides bytes. Parsing borrows the
type and string sections and allocates two compact indexes. Lookups allocate
nothing and require no kernel access.

```rust
use btf::{Btf, Error};

fn tty_layout(bytes: &[u8]) -> Result<(u32, u32, u32), Error> {
    let btf = Btf::parse(bytes)?;
    let tty = btf.unique_struct("tty_struct")?;
    let index = tty.member("index")?.byte_offset()?;
    let link = tty.member("link")?.byte_offset()?;
    Ok((tty.size_bytes(), index, link))
}
```

## Resolve once and reuse

```rust
use btf::{Btf, Error, Field};

fn flags(bytes: &[u8]) -> Result<Field<u32>, Error> {
    let btf = Btf::parse(bytes)?;
    let tty = btf.unique_struct("tty_struct")?;
    tty.member("termios")?.member("c_lflag")?.integer()
}

fn decode(flags: Field<u32>, sample: &[u8]) -> Result<u32, Error> {
    flags.read(sample)
}
```

The returned field owns its offset and byte order. Drop the reader and its
input after setup. Group fields in an application struct as in the
[Linux observability example](examples/observability/README.md).

- Chain `member` for offsets from the original object. To start over at
  the embedded object, use `aggregate()`. Both paths select the exact
  embedded definition, even if its name is ambiguous.
- `integer::<i32>()` requires a whole signed 32-bit integer in four bytes.
  `enum_repr::<u32>()` requires an unsigned four-byte enum and reads its
  numeric value, including values with no named constant. A wrong kind,
  width or sign returns `Error::TypeMismatch` with the resolved type ID.
- `read` accepts packed samples and needs only the bytes through the field.
  Missing bytes return `Error::ShortSample`. The caller must supply the
  same layout and target byte order. BTF cannot identify an arbitrary
  sample or infer a byte swap from a typedef such as `__be32`.

## Pointer targets and arrays

```rust
use btf::{Btf, Error, PointerSize};

fn descriptor_table(bytes: &[u8]) -> Result<bool, Error> {
    let btf = Btf::parse(bytes)?.with_pointer_size(PointerSize::Bits64);
    let fd = btf.unique_struct("fdtable")?.member("fd")?;
    let target = fd.ty().pointee()?.pointee()?;
    Ok(target.aggregate().is_some_and(|s| !s.is_union() && s.name() == b"file"))
}
```

`ty()` keeps the source, strips modifiers and drops the field position. Each
`pointee()` follows one type edge and can return void. Each `array()` returns
the element type and one declared count, including zero for a flexible array.
Use `is_integer::<u8>()` on an element to check its representation. Use
`byte_offset()` on the original member to check byte alignment. Recursive
types are legal, so bound any loop following pointers. These operations
inspect metadata and never access an address.

## Follow a type ID

When an object supplies a type ID, look up that exact record before
searching a second BTF input by name. For example, a `typedef` has its
own name and ID, even when it describes an anonymous struct.

```rust
use btf::{Btf, Error, Kind};

fn alias_of_struct(btf: &Btf<'_>, id: u32) -> Result<bool, Error> {
    let declared = btf.definition_by_id(id)?;
    Ok(declared.kind() == Kind::Typedef && declared.ty()?.kind() == Kind::Struct)
}
```

`definitions()` walks the nonzero IDs without allocating. Resolve a
bounded name with `identifier_at(definition.name_offset())`. Use
`type_by_id` to follow aliases and qualifiers when the original name is
unimportant. ID zero denotes void and has no declaration. A resolved type
can expose an integer encoding, enum, prototype, aggregate, pointer or
array. For a function pointer, call `pointee()?.prototype()` and inspect
that prototype's return ID and arguments. Resolve each ID against its
own input. Pointer cycles are legal, so limit recursive comparisons.

## Object declarations

Use the BTF from the **object** for its data sections. For example, a
compiler can encode a map's capacity as a pointer to an array in an
anonymous struct. Follow that exact struct instead of searching by name.

```rust
use btf::{Btf, Error, PointerSize};

fn capacities(bytes: &[u8]) -> Result<(), Error> {
    let btf = Btf::parse(bytes)?.with_pointer_size(PointerSize::Bits64);
    for variable in btf.variables_in(".maps")? {
        let map = variable?;
        let fields = map.ty.aggregate().ok_or(Error::TypeMismatch(map.ty.id()))?;
        let (_, entries) = fields.member("max_entries")?.ty().pointee()?.array()?;
        let name = btf.identifier_at(map.name_offset)?;
        println!("{name:?} declares {entries} entries");
    }
    Ok(())
}
```

The section's offset can be zero until ELF relocation. Its declared
size is independent of `ty.size_bytes()?`. An exact pointer size, even
inside an array, requires a target width. These operations never read
memory at a pointer.

`btf.parameters()` visits each function prototype once and preserves
unnamed arguments. An argument with a nonzero type ID and zero name can
need a synthesized name when loading an object. Leave a trailing pair
of zeroes alone, as it denotes a variadic prototype. The argument's
`type_offset` locates its name word relative to the type table.

For a struct or union, `type_offset()` identifies the name word and
`name_offset()` identifies the string. A loader can use the first to
replace an invalid compiler-generated tag in a private copy without
altering aliases of the original string. An anonymous aggregate has
name offset zero. Use `btf.identifier_at(offset)` for bounded lookup.

Use the BTF from the **running kernel** for `function_id("…")` and
`typedef_id("…")`. They return the declaration ID, not the prototype or
the aliased type. Each call scans the record directory without allocating
and rejects duplicates. Resolve target IDs at setup, never per event.

## Choosing a definition

- `unique_struct` and `unique_enum` require exactly one matching definition.
  A field present in only one of several same-name structs cannot disambiguate
  them. Inspect candidates in ID order with `structs_named`, `aggregates` or
  `enums`. IDs belong to one input.
- `members()` iterates direct declarations, including anonymous fields. Each
  item can fail while resolving its type. `member("name")` follows unnamed
  structs and unions, counting every path. It never follows pointers.
- `field.aggregate()` and `field.enumeration()` return the actual embedded
  definition through typedefs and qualifiers. There is no second name lookup.
  Child offsets start at the child. A promoted field's `bit_offset()` is
  relative to the aggregate on which `member` was called.
- `bit_offset()` and `bitfield_size()` include legacy integer adjustments.
  `declared_bit_offset()` and `explicit_bitfield_size()` describe just the
  declaring record. `byte_offset()` rejects every bitfield, even an aligned
  one, and rejects positions between bytes.
- `btf.unique_enum("mode")?.value("ACTIVE")?` returns `EnumValue::Signed` or
  `EnumValue::Unsigned`. `values()` yields enumerators in source order.
  Names borrow the original bytes and are read only on request.

## Kernel modules

A module's types continue those of the kernel. Parse the kernel first and
pass it as the base. IDs of the kernel stay valid. Iterators and lookups by
name cover only the module's own definitions, so search the kernel separately.

```rust
use btf::{Btf, Error};

fn module_function(kernel: &[u8], module: &[u8], name: &str) -> Result<u32, Error> {
    let kernel = Btf::parse(kernel)?;
    Btf::parse_split(module, &kernel)?.function_id(name)
}
```

## Limits and validation

Both byte orders, v1 headers of 24 or 32 bytes and kinds 1–19 follow the
[Linux v7.3 UAPI](https://github.com/torvalds/linux/blob/v7.3/include/uapi/linux/btf.h).
An optional layout section must agree with these record shapes. It may also
describe later kinds, as Linux 7.4 does with 20–22. The reader steps over their
records, checks only their length and name, and reports them as `Kind::Other`.
Without a layout for it, a later kind is an error. Parsing
checks contiguous section spans, string termination and offsets, record shapes,
member positions and ID ranges, including forward references. Querying a field
checks the relevant modifier path and known extents, including array dimensions.

| Bound | Limit |
| --- | ---: |
| Standalone input | 32 MiB |
| String table | 16 MiB |
| Non-void IDs | 1,048,575 |
| Combined index capacity | At most 8 MiB |
| Lookup name | 512 bytes |
| Nested aggregates, modifiers or array dimensions | 32 per walk |
| Field search work | 1,048,576 member, modifier and array steps |

The input limit accommodates large offline archives. `index_bytes()` reports
retained vector capacity, excluding the borrowed input and allocator overhead.
A failed allocation returns `Error::Allocation`. Exceeding traversal limits
fails the query even after a match. Named queries require nonempty strings
without NUL. The candidate iterator yields nothing for invalid queries.
Inspection still exposes longer and non-UTF-8 names as bytes.

A successful query describes metadata. It cannot validate an arbitrary memory
access, pointer width or the entire semantic type graph. A raw section omits
pointer width. By default the reader checks a one-byte minimum. With a declared
target width it checks each pointer and array against the immediately declaring
aggregate, even through anonymous children. A caller still has to establish the
target ABI independently. IDs of one source mean nothing in another, except
those that a module shares with its base. ELF extraction, `.BTF.ext`,
CO-RE, program loading and application defaults are outside the codec.

See the [design study](../../docs/btf-study.md), [reproduction instructions](benches/external/README.md)
and [measurements](benches/external/RESULTS.md).
