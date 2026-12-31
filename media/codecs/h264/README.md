# H.264 in Rust

`media-h264` reads packets and byte streams, decodes pictures and encodes progressive
8-bit YUV 4:2:0. It uses `alloc` without `std`, native libraries or unsafe code.

## Encode a clip

This example takes raw I420 from standard input and writes an Annex B stream.
Each input picture is a full plane of Y, then Cb, then Cr, with no row padding.
The arguments give the width, height, frame rate numerator, denominator and luma
quantizer. This command uses 29.97 fps at its exact rate.

```sh
cargo run --release -p media-h264 --example encode -- 320 180 30000 1001 26 < clip.yuv > clip.h264
cargo run --release -p media-h264 --example decode -- clip.h264 decoded.yuv
```

The [encoder example](examples/encode.rs) adds start codes. For an MP4 or Matroska
writer, keep the length prefixes the library already supplies.

```rust
let mut encoder = media_h264::Encoder::new(format, (30_000, 1_001), 26)?;
let setup = encoder.setup().to_vec();
let mut sample = Vec::new();
let kind = encoder.encode(&picture, &mut sample)?;
```

Use `setup` for the payload of `avcC` or for `CodecPrivate`. Each successful call
replaces `sample` with one picture. A four-byte big-endian length precedes each
NAL unit. Record a duration of 1,001 ticks at 30,000 ticks per second here.
Presentation and decode times are the same. The [runnable library example](src/encoder/mod.rs)
also shows how to read the setup and the sample.

The encoder currently uses an IDR for every picture. Each can be decoded independently.
It uses 16×16 intra prediction, CAVLC and no deblocking. Both dimensions must be positive
and even. Only visible samples are read, and H.264 cropping hides the partial macroblocks
at the right and bottom. With unspecified inputs, H.264 signals limited range and
left-sited chroma. Other supported values are carried in the sequence parameter set.

A quantizer of 26 is a reasonable starting point. Smaller numbers preserve more detail.
The encoder may raise it from the requested value to meet the level's bit limits. At
51 it can also discard small AC coefficients. A picture that still cannot fit returns
`EncodeError::Level`. An error leaves the caller's sample untouched.

## Comparison

These commands build the two Rust examples and check generated streams against
FFmpeg through PyAV and, optionally, a system FFmpeg built with OpenH264. The
reference decodes must produce the full frame count and identical visible samples.
The quality comparison needs a PyAV build with libx264.

```sh
cargo build --release -p media-h264 --example encode --example decode
uv run media/scripts/h264encode.py target/release/examples --count 572 --openh264 --quality
```

On the [generated motion clip](../../scripts/h264encode.py), a square crosses a scrolling
pattern for 60 frames at 320×180 and 30 fps. Both encoders make an all-intra stream.
x264 uses the medium preset, Baseline, a single thread and an I/P quantizer ratio
of one. Rates include all Annex B bytes. Rust writes the parameter sets once,
x264 before each picture. Rust can increase the requested QP to fit level limits.
PSNR uses the mean squared error over
all luma samples and a peak value of 255. PyAV 19.1.0 supplied libavcodec 63.24.100.

| Requested QP | Rust kbit/s | Rust Y-PSNR (dB) | x264 kbit/s | x264 Y-PSNR (dB) |
| ---: | ---: | ---: | ---: | ---: |
| 18 | 1,701.63 | 49.17 | 1,363.46 | 46.95 |
| 26 | 1,236.82 | 45.59 | 946.71 | 44.32 |
| 34 | 883.78 | 38.98 | 696.91 | 35.83 |
| 42 | 488.52 | 30.56 | 466.90 | 30.44 |

Compare at similar rates. Around 900 kbit/s x264 reached 44.32 dB at 947 kbit/s
and the Rust encoder reached 38.98 dB at 884 kbit/s. Equal QPs give different
rates. This one synthetic scene only measures intra coding.
