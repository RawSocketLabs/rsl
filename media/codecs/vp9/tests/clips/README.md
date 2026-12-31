# VP9 test pictures

`keys.vp9` is a single indexed packet of eight independent keyframes. The inputs are synthetic
test patterns encoded with libvpx-vp9. The luma and chroma planes visible after decoding each
one have the CRC32 checksums recorded in `pictures.rs`. These cover the four profiles, RGB,
both directions of 2:1 chroma subsampling, odd sizes as small as 9 by 9, lossless coding,
segmentation and a grid of two by two tiles.

To make a new file and print the reference checksums from libvpx, run from the workspace root

```sh
uv run --offline media/scripts/vp9pictures.py --packet "$TMPDIR/keys.vp9" 480 229 173 118 416 372 497 23
```

Encoders and pattern generators vary across versions. Tests use the stored coded bytes.
The larger comparison suite generates its inputs outside the checkout.
