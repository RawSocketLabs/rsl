# media-opus

Pure Rust Opus packets and stream headers, with `no_std` and `alloc`. The decoder reads SILK,
CELT and hybrid packets, including mapped multistream audio. The encoder makes one 20 ms
full-band CELT frame per packet. It accepts one or two channels at 48 kHz.

For a complete file, [rmedia convert](../../cli/README.md#make-a-small-ogg-opus-file)
and `media::Source::convert` handle Ogg pages, delay, trimming and sample-rate conversion.
Use the packet encoder directly when writing your own container or transport.

## Encode a stream

Choose `Encoder::mono()` for 64 kbit/s or `Encoder::stereo()` for 128 kbit/s. To change the
total rate use, for example, `Encoder::stereo().bitrate(96_000)?`. The rate includes the
one-byte packet header and excludes the container. Each additional byte costs 400 bit/s.
The range starts at 24 kbit/s per channel and ends at 510 kbit/s in total.

Supply one slice of finite samples in −1 to 1 per channel, left first. Save
`encoder.head().write()` as the Opus identification packet. Each call to `encode` takes
960 samples per channel and appends one packet to your buffer. Empty the buffer after
passing the packet to your container, or split it at multiples of `encoder.packet_bytes()`.

Always call `finish`, even with no samples left. It appends one or two packets to flush
the last 120 samples through the overlapping transforms. Subtract the returned padding
from the decoded sample count to get the last Ogg granule position. A recording of 961
samples has two packets, 120 samples of pre-skip and 839 of padding. The last position is
1,081. The decoder returns every sample including both ends. The container reader decides
which samples to play.

## Check interoperability

Build the examples and run the comparison from the workspace root with libopus installed.

```sh
cargo build --release -p media-opus --examples
uv run media/scripts/opusencode.py target/release/examples --all-rates --quality
```

The script checks the range of each packet and compares the Rust and libopus decoders
sample by sample. This checks how both decoders interpret the same raw bits, which
leave the final range unchanged. The full sweep covers 2,372 streams, 21,348 packets and
30,481,920 decoded samples including padding.

To check the finished files with PyAV and FFmpeg built with libopus, run the following
from the workspace root. This checks the original rate in OpusHead, every packet's
size and time, both decoders' sample counts and the level and timing of distinct test
tones in each channel. It includes very short recordings and exact Ogg page boundaries.

```sh
cargo build --release -p media-cli
uv run media/scripts/opusfile.py target/release/rmedia
```

The quality run feeds each encoder the same half-second synthetic signals and decodes
both outputs with libopus. It uses constant-size packets and 120 samples of lookahead in
both cases. These are signal-to-noise ratios in dB after removing delay and padding.
They measure waveform error and say little about listening preference or speech quality.
At the default rates the script also checks the Rust encoder against the original signal.
It requires at least 40 dB for the mono and separate stereo tones, 27 dB for the sweep,
6 dB for clicks and 8 dB for the stereo mix.

| Test signal | Total kbit/s | media-opus | libopus 1.6 low delay |
|---|---:|---:|---:|
| 440 Hz tone | 64 | 47.85 | 39.91 |
| Frequency sweep | 64 | 30.21 | 28.30 |
| White noise | 64 | 2.85 | 3.70 |
| Isolated clicks | 64 | 7.65 | 7.57 |
| Separate stereo tones | 128 | 47.74 | 39.60 |
| Clicks left, steady tone right | 128 | 31.49 | 26.72 |
| Same sweep in both channels | 64 | 26.49 | 28.39 |
| Stereo mix with noise | 128 | 9.41 | 9.31 |

The encoder codes the channels separately. This costs bits when the channels are
similar. It reserves extra bits for strong frequency bands and switches from one long
transform to eight short ones on sharp attacks. Voice-specific SILK encoding, variable
bit rates, packet loss protection and surround encoding are outside this version.
