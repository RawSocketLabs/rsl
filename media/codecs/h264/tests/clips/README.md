# Test clips

Raw H.264 streams with start codes (Annex B), without any picture that depends on another one. The checksums of their
pictures in [`clips.rs`](../it/clips.rs) are from FFmpeg's decoder (libavcodec 63, by way of PyAV 19.1). Those with `cabac`
in their names have contexts (CABAC), and the others codes (CAVLC).

- `random-*` are among the streams that [`h264pictures.py`](../../../../scripts/h264pictures.py) makes up. Their names say
  the layout of the planes, how many bits a sample has, and whether some macroblocks are stored without loss. Each has
  macroblocks of all kinds with levels, quantizers, scaling lists, slices and settings for smoothing picked at random.
- `video-*` are two pictures of ffmpeg's `testsrc2`, 176 by 144, as an encoder makes them (NVENC):

  ```sh
  ffmpeg -f lavfi -i testsrc2=s=176x144:r=25,format=yuv420p -frames:v 2 -c:v h264_nvenc -preset p6 -rc constqp -qp 32 \
    -g 0 -bf 0 -coder cavlc video-420-8.h264
  ```

  `video-420-8` and `video-cabac-420-8` hold the same pictures. NVENC writes no CABAC in 4:4:4, even if it is asked to.

  `video-cabac-420-8-x264` is the same video from x264 (core 165, by way of PyAV) with `keyint=1:qp=32:threads=1`. Its first
  slice has a stray bit after its end, as many of that encoder do.
