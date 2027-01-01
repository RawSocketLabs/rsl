# Test streams

`random.obu` and `broken.obu` are AV1 streams of headers that [`av1check.py`](../../../../scripts/av1check.py) makes up,
with everything picked at random that a sequence or a frame can say. Behind the headers are a few random bytes instead of
tiles, so there are no pictures in them. Each file has several streams one after another, and so have the others, which are
about [tiles](#tiles) and [pictures](#pictures).

- `random.obu` breaks no rule. ffmpeg's `trace_headers` reads the same numbers from it as the script does.
- `broken.obu` also has headers that break a rule or end too early, frames that depend on lost ones, units that come at the
  wrong place, and layers that a decoder skips. Its streams were picked out of 1,200, so that each rule is broken that was
  broken in any of them.

The checksums in [`clips.rs`](../it/clips.rs) are of what the script's own reader says, which follows the syntax tables of
the specification line by line. To make the files again, and to see what differs in one:

```sh
python3 -B media/scripts/av1check.py --clip media/codecs/av1/tests/clips/random.obu $(seq 2 2 60)
python3 -B media/scripts/av1check.py --clip media/codecs/av1/tests/clips/broken.obu 49 161 209 221 251 303 349 373 379 383 387 \
  427 511 553 585 667 669 683 725 849 895 1059 1157 1181 1255 1351 1405 1425 1481 1495 1541 1645 1679 1739 \
  1915 1979 2021 2271 2395
python3 -B media/scripts/av1check.py target/release/examples/headers NEW_FOLDER media/codecs/av1/tests/clips/*.obu
```

## Tiles

`still.obu` has keyframes of real encoders: libaom, SVT-AV1 and rav1e, as ffmpeg calls them. They show ffmpeg's own test
patterns (`testsrc2`, `mandelbrot` and others, some with noise), so nobody else has a right to them. They were picked out
of 207 streams with random settings, by how much code of `src/tile/` each one reaches that the ones before it don't. Among
them are 4:2:0, 4:2:2 and 4:4:4 with 8 and 10 bits, palettes, segments, changes of the quantizer from block to block,
restoration, and several tiles.

Every tile ends with a mark right after its last symbol. A reader that takes one wrong turn before it goes astray, and
doesn't find the mark. That is what the tests in [`tile/tests.rs`](../../src/tile/tests.rs) look at. The same test reads any
other streams of keyframes:

```sh
AV1_STREAMS=FOLDER_OF_OBU_FILES cargo test --release -p media-av1 --lib -- --ignored --nocapture
```

## Pictures

What [`pictures.rs`](../it/pictures.rs) decodes has to be exactly what dav1d does. Its checksums are of that.

- `plain.obu` has keyframes of libaom without a loop filter, CDEF or restoration, of ffmpeg's test patterns again. They were
  picked out of 658 streams with random settings: 11 by how much more of `src/tile/` each one reaches, and two of each of 12
  kinds of samples.
- `made.obu` has random headers with random tiles, which use every tool in every combination that the standard allows for a
  keyframe without filters. Any bytes are symbols of something, so such tiles only lack the mark at their end, and each is cut
  off soon after its last block. Some seeds are there because a decoder with a certain mistake got only those wrong.
- `still.obu` also checks the decoded samples after filtering.
- `copies.obu` has ten still pictures encoded with libaom (screen content, intra block copy enabled, speed 2).
  Each plane repeats a square of randomly colored rectangles, with some rows of squares shifted sideways. Copies
  move by odd numbers of samples in either or both directions, so color can come from halfway between samples.
  The clip includes both superblock sizes, two tiles, split transforms, gray and all three color layouts, and
  samples of 8, 10 and 12 bits. The last three pictures have copies corrected by nonzero coefficients with the
  largest transforms, lossless 4x4 transforms and the reduced set of transform types, respectively.
- `inter.obu` joins eleven streams of ffmpeg test patterns from libaom, SVT-AV1 and rav1e. They include a rotating
  pattern, changes in resolution, super-resolution, several tiles, hidden frames, inherited and predicted segments
  and motion projected from other pictures. Between them they exercise all eight choices of compound motion,
  distance weights, masks from wedges and differences, mixtures with intra predictions, overlapping blocks and
  both local and global warping. There are gray pictures and all three color layouts, with 8, 10 and 12 bits.
  The last stream is a moving 4:4:4 pattern with 10-bit samples and overlapping and warped predictions.
- `grain.obu` contains eleven streams of libaom test patterns, including odd sizes and a picture with an identity
  color matrix. The first six and the last have custom film grain parameters in place of the encoder's presets.
  They cover all four filter radii and shifts, zero and nonzero seeds, luma-only and chroma-only grain and
  strengths taken from luma. The other four include inter prediction, a frame shown later, inherited grain
  parameters, and the last partial blocks in 4:2:2 and 4:2:0. The checksum includes the grain added by dav1d.
- `filtered.obu` uses random tiles like `made.obu`. Its 28 pictures cover the 16 self-guided settings, Wiener filtering,
  all upscaling denominators and restoration stripes ending at or near the bottom of a picture. The clip has 8-, 10-
  and 12-bit samples. Both clips of random tiles have a wrong end mark, but no blocks are missing, so all filters run.

To reproduce the two generated clips and check a stream against dav1d, run these commands from the workspace root.

```sh
python3 -B media/scripts/av1pictures.py --clip media/codecs/av1/tests/clips/made.obu 15533 2800 3 4 5 7 8 9 11 13 14 15 21 25 28 \
  29 30 31 33 35 41 42 44 45 46 50 53 55 56 58 62 63 64 65 67 70 72 73 75 76 79 81 83 87 102 103 101305 105895
python3 -B media/scripts/av1pictures.py --filtered --clip media/codecs/av1/tests/clips/filtered.obu \
  3158 2121 2139 823 1343 3082 1611 3385 2775 1447 3184 1917 1133 1933
python3 -B media/scripts/av1pictures.py target/release/examples/decode NEW_FOLDER media/codecs/av1/tests/clips/plain.obu
python3 -B media/scripts/av1pictures.py target/release/examples/decode OTHER_FOLDER --filtered --random 1000
```

## Argon verification streams

Keep [AOMedia's Argon AV1 archive](https://aomedia.org/av1-video-decoder-verification-tool/) outside the checkout.
Use the original zip (tested with v2.1.1). The checker reads compressed streams and expected checksums directly
from it. It never runs the programs in the archive. From the workspace root, with the zip at `$TMPDIR/argon.zip`:

```sh
cargo build --release -p media-av1 --example decode
media/scripts/av1argon.py target/release/examples/decode "$TMPDIR/argon.zip" --jobs 4
media/scripts/av1argon.py target/release/examples/decode "$TMPDIR/argon.zip" --suite tiles
media/scripts/av1argon.py target/release/examples/decode "$TMPDIR/argon.zip" --match 'profile2_core/test15351.obu'
```

The default set includes all three core profiles, low-overhead streams and profile switches. Add `--suite special`
for large frames, `--suite stress` for the stress cases, `--suite tiles` for large scale tiles or `--suite all`
for all four sets. These exclude the deliberate bitstream errors. Each worker can use up to 4 GiB for decoding
and the tile cases can use another 4 GiB for anchor pictures. `--memory` sets the total per worker in bytes.
For tile cases the example splits that amount equally between the decoder and the anchors.

The reference checksums in `md5_ref` cover the raw planes of every shown layer at operating point zero, with film
grain applied. The example writes those samples to a pipe, so the raw frames never need a file. Any decoder error,
damaged picture or checksum mismatch fails the check. The normal decoder still selects the best spatial layer.

For tile streams, the checker passes `--argon-tiles` to the example. Argon's metadata type 30 gives the numbers
of anchor frames and tile lists. After decoding the anchors, the example uses `Decoder::camera` with the next
frame header. The checksum covers the planes of each listed tile in order, omitting the anchors and empty
cells of the output grid. Applications with other sources of anchors can use the same API without that metadata.
