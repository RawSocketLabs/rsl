# compression — design

Compression is stateful and may expand its input. It is therefore modeled with separate encoder
and decoder contexts that append to caller-visible output buffers and report exact byte counts.
Algorithms define their own flush and dictionary semantics rather than hiding them behind a
universal transformation API.

This crate does not own cryptographic “compression functions” such as the internal block function
of SHA-256. Those operations are inseparable layers of their cryptographic primitives and remain
in `crypto`.

## DEFLATE

The decoder does no I/O and can stop at any bit. A symbol is read from a copy of the bits that are
held, and the copy only replaces them once all of the symbol is there, with its extra bits and its
distance. So a stream in pieces of one byte takes the same path as a whole one, and no state is
needed for half a symbol. A repetition has at most 48 bits, which always fit into the 63 that are
held.

It keeps the last 32 KiB of the output itself, as the caller may take the output away between two
calls. Within a call, it reads repetitions straight from the output.

The limit is per call, and not on the whole stream, so that one decoder serves both callers that
know the size and callers that pass the output on.

The encoder finds repetitions by the hash of their first three bytes, and tries whether one that
starts a byte later is longer, as zlib does. A block has up to 32,768 bytes or repetitions. Its
codes are the best there are within the limit on their length (package-merge), and of the three
kinds of blocks it takes the one with the fewest bits. A place is only looked at once 261 bytes
follow it or a flush comes, so that a split of the input can't change the result.

It can't fail, and its error type says so.
