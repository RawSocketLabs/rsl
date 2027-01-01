# Test clips

[`opuscheck.py`](../../../../scripts/opuscheck.py) made them with libopus 1.6, among many others that are not kept.
Each `.bit` file has three things for every packet: its size, the final range that a decoder ends up with, both as
32-bit numbers with the highest byte first, and the packet. The `.pcm` file next to it has the samples that libopus
decodes, 16 bits each, the lowest byte first, left and right in turn. For more than two channels, a `.head` file has the
header that containers store.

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
- `hybrid` goes from each of SILK, CELT and hybrid mode to both others. Here, too, some packets are empty. The last two
  are frames of 2.5 ms, which are shorter than the change to them.
- `random-hybrid` is like `random`, with packets of hybrid mode. The first and the last few are for what is rare. In front
  are three frames of CELT: one at the start of the stream, one that takes all the bytes that are left, and one that
  would have more than there are. In the end, there is a frame of CELT for a change to CELT, whose first packet is
  missing once, and one for a change to SILK, which has one for that as well.
- `surround` has another tone and noise in each of six channels, for which it needs four streams.
