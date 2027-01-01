# rtsp

Read and write RTSP control messages and interleaved media on one byte stream.
The crate uses `no_std` and `alloc`. The caller owns the connection,
timing and choice of media. `Playback` handles control for one RTSP/1.0 track.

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
204 and 304 replies end at the empty line. RTSP/1.0 and RTSP/2.0 are recognized
numerically even with leading zeros, following RFC 2326 section 3.1,
[RFC 2068 section 3.1](https://www.rfc-editor.org/rfc/rfc2068#section-3.1)
and RFC 7826 section 4.1. Output uses unpadded version numbers. Unknown method
and version tokens are retained on input. `Headers` preserves order and repetitions.

This implementation accepts CRLF and single-line UTF-8 fields. It rejects
folded fields, transfer codings, repeated lengths, heads over 16 KiB and
bodies over 1 MiB. It does not assign meaning to the request target or parse
the body. The caller supplies `CSeq` and any `Content-Type`. `Line::encode`
supplies the length. No sockets, codec, HTTP layer or async runtime are required.

## Control one on-demand track

Use `Playback` with a fixed presentation URL and a prepared session description.
The SDP media line uses port zero and `a=control:trackID=0`. Provide fresh
random session and source identifiers for each connection.

```rust
use core::time::Duration;
use rtsp::{Channels, Item, Playback, Position, State};

let base = "rtsp://127.0.0.1:8554/media/";
let sdp = b"v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=Example\r\nt=0 0\r\na=control:*\r\n\
            m=video 0 RTP/AVP 96\r\nc=IN IP4 0.0.0.0\r\na=rtpmap:96 H264/90000\r\n\
            a=control:trackID=0\r\n";

// Fixed numbers only for this example.
let mut playback = Playback::new(base, sdp, Duration::from_secs(3), 17, 91)?;
let input = b"SETUP rtsp://127.0.0.1:8554/media/trackID=0 RTSP/1.0\r\n\
              CSeq: 4\r\nTransport: RTP/AVP/TCP;unicast;interleaved=6-7\r\n\r\n";
let (Item::Message(request), _) = Item::parse(input)? else { panic!() };
let first = Position { elapsed: Duration::ZERO, sequence: 21, timestamp: 4900 };
let reply = playback.respond(request, first)?;
assert!(reply.starts_with(b"RTSP/1.0 200 OK\r\nCSeq: 4\r\n"));
assert_eq!(playback.channels(), Some(Channels { media: 6, control: 7 }));
assert_eq!(playback.state(), State::Ready);
# Ok::<(), rtsp::Error>(())
```

Write each reply in full before acting on the new state. During playback,
continue reading control requests and consuming incoming RTCP on the negotiated
channel. Keep the next packet and its sequence number across PAUSE. Resume
with the same position on a PLAY without a range. The timestamp for the
`RTP-Info` header maps normal play time to RTP time, including any initial
video reordering delay.

The service accepts OPTIONS, DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN and empty
`GET_PARAMETER` or `SET_PARAMETER` requests. It chooses interleaved unicast
`RTP/AVP/TCP` for one track. A client can specify the start as `npt=0-`
on the initial PLAY, including clock forms such as `npt=00:00:00.000-`.
It can also send the entire range from the description, such as `npt=0-2.002`.
The server echoes Timestamp and accepts Scale and Speed at the normal rate.
It returns 456 for unsupported seeks and timed pauses and 457 for a range
outside the presentation. Recording, authentication and multiple presentations
are outside this service. An RTSP/2.0 request gets a
505 reply. The wire codec can be used independently of these choices.
