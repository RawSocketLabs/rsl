# compression

Compression and decompression for the RSL stack: `no_std` with `alloc`, no `unsafe`, no
dependencies.

| Module | Standard | Decoder | Encoder |
|---|---|---|---|
| `deflate` | DEFLATE, RFC 1951 | yes | yes |
| `zlib` | zlib, RFC 1950 | yes | yes |

A whole stream at once, with a limit on what may come out of it:

```rust
use compression::zlib::{Decoder, Encoder};

let stream = Encoder::encode(b"to be or not to be");
assert_eq!(Decoder::decode(&stream, 100)?, b"to be or not to be");
# Ok::<(), compression::zlib::Error>(())
```

In pieces of any size, a coder keeps what it needs between the calls. This is a filter from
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

## What an encoder promises

- **One level.** It is about as strong as zlib's default, and there is nothing to choose.
- **The same input gives the same stream**, however it was split. Only flushes change it.
- **`Flush::Sync` ends at a byte**, with everything so far before it. SSH, WebSocket and PPP need
  that.
