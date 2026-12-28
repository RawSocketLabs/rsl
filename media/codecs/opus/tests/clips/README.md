# Test clips

[`opuscheck.py`](../../../../scripts/opuscheck.py) made them with libopus 1.6, among many others that are not kept.
Each `.bit` file has three things for every packet: its size, the final range that a decoder ends up with, both as
32-bit numbers with the highest byte first, and the packet. The `.pcm` file next to it has the samples that libopus
decodes, 16 bits each, the lowest byte first, left and right in turn.

- `mixed` is noise, a tone and clicks, encoded with CELT. Every second packet has another frame length, bandwidth, bit
  rate or number of channels.
- `random` has random bytes that are packets of CELT. Those that would be louder than 1 were left out.
- `speech` is the same sound as `mixed`, encoded with SILK. Here, too, every second packet has other settings.
- `random-speech` is like `random`, with packets of SILK. The first four are for what is rare: a frame of CELT at the
  start of the stream, a filter whose sums do not fit into 32 bits, the longest pitch, and weights for stereo that
  change by more than fits into 16 bits.
- `gaps` goes from SILK to CELT and back. Some packets are empty, in every mode, at every change, and at the end for so
  long that CELT is down to noise. What takes their place in CELT depends on the last digits of the samples before, so a
  decoder can only come close to it. The noise in this one was chosen for that to matter little.
