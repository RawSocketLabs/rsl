# Test clips

Raw H.264 streams with start codes (Annex B). In those with `p` in their names, pictures depend on others before them
(slices of type P), in those with `b` also on two at once, and on later ones (type B), and in all others none does. Those
with `cabac` have contexts (CABAC), and the others codes (CAVLC). Those with `fields` have pictures that are one field.
Those with `pairs` have frames in which each pair of macroblocks can be two fields (MBAFF). Of those, the random ones that
depend on other pictures also have some that are one field. The checksums of their pictures in
[`clips.rs`](../it/clips.rs) are from FFmpeg's decoder (libavcodec 63, by way of PyAV 19.1).

- `random-*` are among the streams that [`h264pictures.py`](../../../../scripts/h264pictures.py) makes up. Their names say
  the layout of the planes, how many bits a sample has, and whether some macroblocks are stored without loss. Each has
  macroblocks of all kinds with levels, quantizers, scaling lists, slices and settings for smoothing picked at random.
  Those with `p` or `b` also have blocks, vectors, lists of pictures, weights and gaps between frames of all kinds.
- `video-*` are two pictures of ffmpeg's `testsrc2`, 176 by 144, as an encoder makes them (NVENC):

  ```sh
  ffmpeg -f lavfi -i testsrc2=s=176x144:r=25,format=yuv420p -frames:v 2 -c:v h264_nvenc -preset p6 -rc constqp -qp 32 \
    -g 0 -bf 0 -coder cavlc video-420-8.h264
  ```

  `video-420-8` and `video-cabac-420-8` hold the same pictures. NVENC writes no CABAC in 4:4:4, even if it is asked to.

  `video-cabac-420-8-x264` is the same video from x264 (core 165, by way of PyAV) with `keyint=1:qp=32:threads=1`. Its first
  slice has a stray bit after its end, as many of that encoder do.

  `video-p-*-x264` are ten pictures of the same video from x264, which also fades to black. Its options are
  `keyint=99:qp=38:bframes=0:ref=4:scenecut=0:partitions=all:me=umh:subme=9:threads=1`, and `cabac=0:8x8dct=0:weightp=1:slices=2`
  or `cabac=1:8x8dct=1:weightp=2`. The units with these options are left out.

  `video-b-*-x264` are the same, but instead of `bframes=0` with `bframes=2:b-adapt=0:weightb=1:direct=spatial:cabac=0:8x8dct=1:slices=2`
  or `bframes=3:b-adapt=0:weightb=1:direct=temporal:b-pyramid=normal:cabac=1:8x8dct=1`.

  `video-b-fields-cabac-420-8` is interlaced, and also from NVENC. More of its pictures are kept than it says there has to
  be room for (`max_dec_frame_buffering`), as others depend on its B pictures. Units with notes or with parameter sets
  that are there again are left out.

  ```sh
  ffmpeg -f lavfi -i testsrc2=s=176x144:r=50,format=yuv420p,tinterlace=interleave_top -frames:v 7 -c:v h264_nvenc \
    -preset p5 -rc constqp -qp 38 -flags +ildct+ilme -g 99 -bf 5 -b_ref_mode each -coder cabac fields.h264
  ```

  `video-b-pairs-cabac-420-8-x264` are eight pictures of an interlaced video like that one, from x264. It has pairs of both
  kinds next to each other. Its options are `interlaced=1:tff=1:keyint=99:qp=38:bframes=3:b-adapt=0:weightb=1:direct=temporal`
  and `b-pyramid=normal:cabac=1:8x8dct=1:ref=4:scenecut=0:partitions=all:me=umh:subme=9:threads=1`.
