# compression

Compression and decompression for the RSL stack: `no_std` with `alloc`, no `unsafe`, no
dependencies.

| Module | Standard | Decoder | Encoder |
|---|---|---|---|
| `deflate` | DEFLATE, RFC 1951 | yes | not yet |
| `zlib` | zlib, RFC 1950 | yes | not yet |

A whole stream at once, with a limit on what may come out of it:

```rust
use compression::zlib::Decoder;

let stream = [
    0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06, 0x2c, 0x02, 0x15,
];
assert_eq!(Decoder::decode(&stream, 100)?, b"hello");
# Ok::<(), compression::zlib::Error>(())
```

In pieces of any size, a decoder keeps what it needs between the calls. This is a filter from
standard input to standard output:

```sh
cargo run --release -p compression --example unzlib < in.z > out
```

Every algorithm implements the same two traits, `Compressor` and `Decompressor`. A call says
exactly how many bytes it consumed and appended, so what follows a stream is never lost.

## What a decoder promises

- **A limit on the output.** A few bytes can stand for a thousand times as many. A decoder never
  appends more in a call than the caller allows, and can go on from there.
- **Cut streams are errors.** With `Flush::Finish` a stream has to end in the input.
- **The same streams as zlib.** What zlib refuses is refused, such as incomplete codes and
  distances before the start. A preset dictionary is not supported, and gives its own error.
