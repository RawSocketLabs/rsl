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

## Motion and hidden references

`motion.ivf` holds 32 packets, with three hidden frames and 32 displayed pictures. Its 12-bit
4:2:2 test pattern exercises two tile rows, segmentation, compound prediction and probability
updates. The test checks a retry after a late decoding failure on every coded frame. The CRC32
values cover the visible Y, U and V planes in that order, in little-endian 16-bit samples.

To encode the same pattern with libvpx, run both passes in a scratch directory.

```sh
ffmpeg -nostdin -filter_threads 1 -f lavfi -i 'testsrc2=s=192x104:r=15,scale=192:104,format=yuv422p12le' \
    -frames:v 32 -an -threads 1 -pix_fmt yuv422p12le -c:v libvpx-vp9 -g 32 -speed 2 -b:v 30k \
    -lag-in-frames 25 -auto-alt-ref 1 -frame-parallel 0 -aq-mode 2 -tile-rows 2 -tile-columns 0 \
    -passlogfile motion -pass 1 -f null -
ffmpeg -nostdin -filter_threads 1 -f lavfi -i 'testsrc2=s=192x104:r=15,scale=192:104,format=yuv422p12le' \
    -frames:v 32 -an -threads 1 -pix_fmt yuv422p12le -c:v libvpx-vp9 -g 32 -speed 2 -b:v 30k \
    -lag-in-frames 25 -auto-alt-ref 1 -frame-parallel 0 -aq-mode 2 -tile-rows 2 -tile-columns 0 \
    -passlogfile motion -pass 2 motion.ivf
```

Encoders and pattern generators vary across versions. Tests use the stored coded bytes.
The larger comparison suite generates its inputs outside the checkout.
