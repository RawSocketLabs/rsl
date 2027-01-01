# rtsp

Read and write RTSP control messages and interleaved media on one byte stream.
The crate uses `no_std` and `alloc`. The caller owns the connection, timing,
transport negotiation and choice of media.

## Read from a buffer

```rust
use rtsp::{Frame, Item, Line, Method, Version};

let bytes = b"OPTIONS * RTSP/1.0\r\nCSeq: 7\r\n\r\n$\x01\x00\x03abc";
let (Item::Message(request), rest) = Item::parse(bytes)? else {
    panic!("expected a request")
};
assert_eq!(request.headers.single("cseq")?, Some("7"));
assert_eq!(request.line, Line::Request { method: Method::Options, target: "*" });
let (frame, rest) = Item::parse(rest)?;
assert_eq!(frame, Item::Frame(Frame { channel: 1, data: b"abc" }));
assert!(rest.is_empty());

let response = Line::Response { status: 200, reason: "OK" }
    .encode(Version::V1, &[("CSeq", "7"), ("Public", "OPTIONS")], &[])?;
assert!(response.ends_with(b"Content-Length: 0\r\n\r\n"));
# Ok::<(), rtsp::Error>(())
```

## Read in chunks

```rust
use rtsp::{Decoder, Item};

let mut reader = Decoder::new();
let chunks: &[&[u8]] = &[b"$\x05", b"\x00\x03a", b"bc$\x06\x00\x01z"];
let mut channels = Vec::new();
for mut chunk in chunks.iter().copied() {
    while let Some(item) = reader.feed(&mut chunk)? {
        if let Item::Frame(frame) = item {
            channels.push(frame.channel);
        }
    }
}
assert!(reader.is_empty());
assert_eq!(channels, [5, 6]);
# Ok::<(), rtsp::Error>(())
```

`Item::parse` borrows the caller's bytes. `Decoder::feed` copies just the current
item into reusable storage. The returned item borrows that storage. Check
`is_empty` at EOF and stop after a framing error. A partial item cannot be
resynchronized by searching for a dollar sign inside an arbitrary binary body.
To send an interleaved packet, write `Frame::prefix()` then the packet bytes.

## Wire coverage

The framing follows [RFC 2326](https://www.rfc-editor.org/rfc/rfc2326)
sections 4, 6, 7 and 10.12 and [RFC 7826](https://www.rfc-editor.org/rfc/rfc7826)
sections 5, 14 and 20.2.2. Both versions use an explicit octet count, zero if
absent, and four-byte prefixes for interleaved packets. RTSP/1.0 informational,
204 and 304 replies end at the empty line. Version numbers compare numerically,
including zero-padded forms on input, following RFC 2326 section 3.1,
[RFC 2068 section 3.1](https://www.rfc-editor.org/rfc/rfc2068#section-3.1)
and RFC 7826 section 4.1. Output uses unpadded version numbers. Unknown method
and version tokens are retained on input. Header order and repeated fields are available through `Headers`.

This implementation accepts CRLF and single-line UTF-8 fields. It rejects
folded fields, transfer codings, repeated lengths, heads over 16 KiB and
bodies over 1 MiB. It does not assign meaning to the request target or parse
the body. The caller supplies `CSeq` and any `Content-Type`. `Line::encode`
supplies the length. No sockets, codec, HTTP layer or async runtime are required.
