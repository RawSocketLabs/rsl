# H.264 in Rust

`media-h264` reads packets and byte streams, decodes pictures and encodes progressive
8-bit YUV 4:2:0. It uses `alloc` without `std`, native libraries or unsafe code.

## Encode a clip

This example takes raw I420 from standard input and writes an Annex B stream.
Each input picture is a full plane of Y, then Cb, then Cr, with no row padding.
The arguments give the width, height, frame rate numerator, denominator and luma
quantizer. The optional last argument gives the maximum number of pictures between
keyframes. This command uses 29.97 fps at its exact rate and starts a new group
every 60 pictures.

```sh
cargo run --release -p media-h264 --example encode -- 320 180 30000 1001 26 60 < clip.yuv > clip.h264
cargo run --release -p media-h264 --example decode -- clip.h264 decoded.yuv
```

The [encoder example](examples/encode.rs) adds start codes. For an MP4 or Matroska
writer, keep the length prefixes the library already supplies.

```rust
let mut encoder = media_h264::Encoder::new(format, (30_000, 1_001), 26)?.key_interval(60);
let setup = encoder.setup().to_vec();
let mut sample = Vec::new();
let kind = encoder.encode(&picture, &mut sample)?;
```

Use `setup` for the payload of `avcC` or for `CodecPrivate`. Each successful call
replaces `sample` with one picture. A four-byte big-endian length precedes each
NAL unit. Record a duration of 1,001 ticks at 30,000 ticks per second here.
Presentation and decode times are the same. The [runnable library example](src/encoder/mod.rs)
also shows how to read the setup and the sample.

If the durations differ, use `Encoder::variable(format, (1000, 20), 26)?` for a
shortest frame of 20 milliseconds. The peak rate determines the level and byte
budget. The encoder omits timing from the sequence parameter set. Keep the
original timestamps and durations in the container, including the final duration.

A `Kind::IdrSlice` starts an independently decodable group. Mark that sample as a
keyframe. A `Kind::Slice` is a P picture that can depend on the previous picture.
Call `encoder.request_keyframe()` before encoding a picture that must start a new
group. Omitting the interval or setting it to zero or one makes every picture an IDR.

The encoder uses 16×16 prediction, CAVLC and no deblocking. For P pictures it searches
up to 16 pixels in each direction, refines the motion to a quarter pixel, and skips
blocks whose motion can be inferred and whose residual is zero. Both dimensions must be positive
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
uv run media/scripts/h264encode.py target/release/examples --key-interval 60 --openh264 --quality
```

To check the complete conversion, including cuts and muxing, build `rmedia` as well.
The first command below the build uses the small clips in this repository. The last
adds generated 8-bit and 10-bit clips. It needs PyAV with x264, x265, libvpx and
SVT-AV1, and the system FFmpeg with 10-bit libvpx.

```sh
cargo build --release -p media-cli -p media-h264 --bin rmedia --example encode
uv run media/scripts/videocheck.py target/release
uv run media/scripts/videocheck.py target/release --generate
```

PyAV decodes the input independently. The `encode` example accepts `--like` and
a file containing the output's `avcC` payload instead of width and height. This
reproduces the exact header size charged against each picture. The check compares
every decoded sample of that direct encode with the output of `rmedia`. It also checks
presentation times, durations, colors, dimensions and keyframes in ordinary MP4,
fragmented MP4 and Matroska.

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
rates.

### Prediction from the previous picture

With `--key-interval 60`, both encoders start with one IDR followed by 59 P pictures.
They use one reference and no B pictures. On the same scrolling pattern, the Rust
encoder at QP 26 used 67% fewer bytes than its all-intra run.

| Requested QP | Rust kbit/s | Rust Y-PSNR (dB) | x264 kbit/s | x264 Y-PSNR (dB) |
| ---: | ---: | ---: | ---: | ---: |
| 18 | 604.90 | 50.14 | 609.73 | 50.35 |
| 26 | 407.58 | 45.74 | 421.86 | 46.93 |
| 34 | 294.05 | 39.73 | 280.01 | 36.34 |
| 42 | 201.94 | 32.63 | 167.02 | 30.53 |

For another comparison, pass `--quality-clip LTRPSPS_A_Qualcomm_1.bin` with
`--key-interval 60`. The input is the first 60 pictures of this
[ITU test stream](https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/HEVC_v1/),
decoded to 416×240 YUV 4:2:0 and fed to each H.264 encoder at 30 fps. The script
also accepts other local clips in that pixel format. On this clip the Rust encoder
needed 47% more bytes than x264 at QP 26 for a 0.37 dB advantage in luma PSNR.
These two scenes are examples. Neither predicts the rate for an arbitrary input.

| Requested QP | Rust kbit/s | Rust Y-PSNR (dB) | x264 kbit/s | x264 Y-PSNR (dB) |
| ---: | ---: | ---: | ---: | ---: |
| 18 | 1,491.29 | 45.61 | 1,156.01 | 45.98 |
| 26 | 671.44 | 40.56 | 456.05 | 40.19 |
| 34 | 282.76 | 35.28 | 170.26 | 34.72 |
| 42 | 115.86 | 30.16 | 67.07 | 29.68 |
