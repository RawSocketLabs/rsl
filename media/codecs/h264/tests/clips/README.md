# Test clips

Raw H.264 streams with start codes (Annex B), without any picture that depends on another one. The checksums of their
pictures in [`clips.rs`](../it/clips.rs) are from FFmpeg's decoder (libavcodec 63, by way of PyAV 19.1).

- `random-*` are among the streams that [`h264pictures.py`](../../../../scripts/h264pictures.py) makes up. Their names say
  the layout of the planes, how many bits a sample has, and whether some macroblocks are stored without loss. Each has
  macroblocks of all kinds with levels, quantizers, scaling lists, slices and settings for smoothing picked at random.
- `video-*` are two pictures of ffmpeg's `testsrc2`, 176 by 144, as an encoder makes them (NVENC):

  ```sh
  ffmpeg -f lavfi -i testsrc2=s=176x144:r=25,format=yuv420p -frames:v 2 -c:v h264_nvenc -preset p6 -rc constqp -qp 32 \
    -g 0 -bf 0 -coder cavlc video-420-8.h264
  ```
