# Test clips

[`opuscheck.py`](../../../../scripts/opuscheck.py) made them with libopus 1.6, among many others that are not kept.
Each `.bit` file has three things for every packet: its size, the final range that a decoder ends up with, both as
32-bit numbers with the highest byte first, and the packet. The `.pcm` file next to it has the samples that libopus
decodes, 16 bits each, the lowest byte first, left and right in turn.

- `mixed` is noise, a tone and clicks, encoded with CELT. Every second packet has another frame length, bandwidth, bit
  rate or number of channels.
- `random` has random bytes that are packets of CELT. Those that would be louder than 1 were left out.
