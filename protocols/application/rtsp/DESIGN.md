# RTSP byte streams

## 1. Parse one item at a time

A connection can carry a response, a new request and an interleaved media
packet in one read. Each item has exactly one boundary. `Item::parse` returns
the remaining slice so the caller keeps that boundary. Both text bodies and
media payloads can contain the same bytes as delimiters.

The four-byte interleaved prefix uses network byte order. Writing the prefix
and the existing packet separately avoids making a second copy of each packet.
The caller must finish both writes before sending any other data.

## 2. Bound partial input

`Decoder` searches for the empty line as each header byte arrives. Once the
length is known, it takes only the remaining payload. It retains one item,
allows a split anywhere and never allocates the full advertised length before
receiving bytes. The head is checked when complete and parsed again to produce
a borrowed result. No stored references point into movable storage.

Headers are limited to 16 KiB and text-message payloads to 1 MiB. An interleaved
payload is at most 65,535 bytes. The driver still needs a time limit on incomplete
items and a budget for repeated empty lines.

## 3. Keep control separate from framing

RFC 2326 sections 4.4 and 10.12 and RFC 7826 sections 5.4 and 14 establish the
message boundaries. A malformed or ambiguous length ends processing. A driver
cannot reliably infer where the next message starts. CRLF is required. This
excludes the bare terminators mentioned in RFC 2326 section 4 and the folded
fields allowed by the whitespace grammar in RFC 7826 section 20.1.

A new method, field or version alone need not change the framing. The driver
can decide which requests to serve, track CSeq and Session, and choose the
proper response. Parsing a control message alone establishes no playback or
transport support.

## 4. Serve one fixed presentation

The optional playback state machine applies RFC 2326 sections 10, 12 and
Appendix A.2 to one stream. It compares an incoming target against the given
presentation and track URLs. Only the supplied SDP can be returned. Transport
selection requires an explicit unicast interleaved channel pair or a first
channel with room for RTCP. No request can select a remote data destination.

The caller supplies a position sampled from the actual sender. The state
machine constructs a reply before committing the change. A driver must
serialize control and data writes and drop the connection on a write error.
A pause stops the presentation clock while leaving the RTSP connection and
its timeouts active. The driver is responsible for ending the connection at
end of media. This service does not rewind the source or queue seek requests.
