# AV1 in Rust

`media-av1` reads headers, decodes pictures and encodes 8-bit 4:2:0 video.
The library uses `alloc` without `std`, native codecs or unsafe code.
The [decoder example](examples/decode.rs) takes a raw stream and writes
the visible planes in display order. To inspect headers without decoding,
see [Units and Headers](src/lib.rs).

## Encode planar video

From the workspace root, build the examples and pipe in 320×180 I420.
Each picture consists of Y, Cb and Cr, in that order, with no row padding.
Each chroma plane is half the width and height, rounding both up on odd sizes.

```sh
cargo build --release -p media-av1 --example av1_encode --example decode
target/release/examples/av1_encode 320 180 90 60 < clip.yuv > clip.obu
target/release/examples/decode clip.obu decoded.yuv
```

The last two arguments are optional. The quantizer index defaults to zero
for a lossless round trip. Indices 1 through 255 discard detail. Start at
90 and raise it for smaller files. The keyframe interval defaults to one
for independent pictures. With 60, the first picture and every sixtieth
picture after it can be decoded independently. The raw stream has no clock.
Supply the frame rate and source transfer function separately when playing it.

## Write to a container

```rust
let mut encoder = media_av1::Encoder::new(format, 90)?.key_interval(60);
let setup = encoder.setup().to_vec();
let mut sample = Vec::new();
let kind = encoder.encode(&picture, &mut sample)?;
let key = kind == media_av1::FrameKind::Key;
```

Use `setup` as the [MP4 `av1C` payload](https://aomediacodec.github.io/av1-isobmff/)
or [Matroska `CodecPrivate`](https://www.matroska.org/technical/codec_specs.html#v_av1).
Store `sample` as one temporal unit and give it the picture's timing.
The encoder writes the sequence header again on every keyframe. Only the
[raw example](examples/av1_encode.rs) adds temporal delimiters. There is no
frame reordering or final flush. An error leaves the last successful
sample and reference picture available for retry. Call
`encoder.request_keyframe()` before a seek point.

The [encoder](src/encoder.rs) accepts odd dimensions up to 4096 on either
axis, with at most 4096×2304 samples after rounding both dimensions up to
multiples of 64. It signals Main profile and level index 31 (maximum
parameters). Check the intended player's limits. Unspecified range becomes
limited. Chroma may be left, top left or unspecified. With unspecified
chroma siting, supply the transfer function outside the bitstream too.

## Compare encoders

Build the examples above, then run the following checks. The `decode` example
name is shared by several packages, so build the AV1 one last.

```sh
uv run media/scripts/av1encode.py target/release/examples --aom --quality
uv run media/scripts/av1encode.py target/release/examples --key-interval 1 --aom --quality
uv run media/scripts/av1encode.py target/release/examples --quality-clip LTRPSPS_A_Qualcomm_1.bin
```

The [check](../../scripts/av1encode.py) exercises every quantizer index by
default. The independent header parser checks the quantizer of each Rust picture,
including the quality runs. The script compares dimensions, keyframe positions and frame counts with
dav1d through PyAV. Every visible sample must match the Rust decoder, and
at index zero the original input. `--aom` adds an independent decode with
the system FFmpeg built with libaom. Use `--seed N --count 1` to repeat a
generated case. The comparison with SVT-AV1 needs a PyAV build with that
encoder. External codecs are only used by the checks.

The measurements below use PyAV 19.1.0 and SVT-AV1 4.3.0 at preset 6 with
PSNR tuning and `lp=1`. Each encoder gets the same 60 pictures at 30 fps
with a single keyframe. Rust searches whole-pixel motion against the
preceding reconstruction. SVT uses its random access prediction structure
and can reorder pictures. Rates include every byte of the raw OBU stream.
Y-PSNR uses peak 255 and mean squared error over all visible luma samples.
Index and CRF are separate scales. Compare points at similar rates.

| Encoder | Setting | Scrolling pattern, kbit/s | Y-PSNR, dB | Camera clip, kbit/s | Y-PSNR, dB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust | index 60 | 432.02 | 49.63 | 1193.05 | 43.42 |
| Rust | index 90 | 376.57 | 47.42 | 889.38 | 41.11 |
| Rust | index 120 | 334.68 | 43.50 | 603.22 | 38.25 |
| Rust | index 150 | 281.84 | 41.46 | 393.06 | 35.29 |
| Rust | index 180 | 217.49 | 37.10 | 243.03 | 32.35 |
| SVT-AV1 | CRF 16 | 681.34 | 59.21 | 678.16 | 47.26 |
| SVT-AV1 | CRF 22 | 536.91 | 56.33 | 501.47 | 46.02 |
| SVT-AV1 | CRF 28 | 417.00 | 54.71 | 369.99 | 44.44 |
| SVT-AV1 | CRF 34 | 312.32 | 51.62 | 270.66 | 42.72 |
| SVT-AV1 | CRF 40 | 215.16 | 49.02 | 199.86 | 40.87 |

The generated pattern is a square moving over a scrolling 320×180 background.
At index 90, using the previous picture lowered the Rust rate from 1124.17
to 376.57 kbit/s. The camera clip uses the first 60 frames of the 416×240
[ITU test stream](https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/HEVC_v1/)
named above. Near 380 kbit/s, SVT scored 44.44 dB against 35.29 dB for Rust.
The size of the gap depends on the scene. Pass another local 8-bit 4:2:0
clip with even dimensions to check the tradeoff on your own footage.
