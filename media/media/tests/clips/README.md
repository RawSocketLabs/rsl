# Test clips

Up to two seconds of ffmpeg's test picture and a tone, made with ffmpeg 9.0.3 and NVENC:

```sh
exact="-bitexact -fflags +bitexact"
ffmpeg -f lavfi -i testsrc=s=160x90:r=30000/1001 -f lavfi -i sine=440:r=48000 -t 2 \
  -c:v h264_nvenc -preset p7 -rc constqp -qp 48 -g 15 -bf 2 -pix_fmt yuv420p -c:a aac -b:a 16k \
  -metadata:s:a:0 language=eng -metadata title=Clip $exact talk.mp4
ffmpeg -i talk.mp4 -c copy $exact talk.mkv
ffmpeg -i talk.mp4 -c copy -movflags frag_keyframe+empty_moov+default_base_moof $exact talk.frag.mp4
ffmpeg -i talk.mp4 -c copy -encryption_scheme cenc-aes-ctr \
  -encryption_key 76a6c65c5ea762046bd749a2e632ccbb -encryption_kid a7e61c373e219033c21091fa607bf3b8 \
  $exact talk.enc.mp4
ffmpeg -i talk.mp4 -c:v libvpx-vp9 -crf 60 -b:v 0 -c:a libopus -b:a 16k $exact talk.webm
ffmpeg -i talk.mp4 -vn -c:a libopus -b:a 16k -map_metadata -1 $exact talk.opus
ffmpeg -f lavfi -i sine=440:r=16000 -t 2 -sample_fmt s16 -c:a flac $exact talk.flac
ffmpeg -i talk.mp4 -i talk.flac -itsoffset 0.25 -i talk.flac -map 0:v -map 1 -map 2 -t 1 -c copy \
  -map_metadata -1 -metadata:s:a:0 title=Voice -metadata:s:a:1 title=Comments $exact voices.mkv
ffmpeg -f lavfi -i sine=440:r=44100 -t 1 -c:a libmp3lame -b:a 32k $exact tone.mp3.mp4
ffmpeg -f lavfi -i sine=440:r=48000 -t 0.01 -c:a pcm_s24le $exact tone.pcm.mp4
```

The WebM clip has 10-bit AV1 video with film grain. The second and twelfth packets each include hidden frames,
and the third and thirteenth show a stored frame.

```sh
ffmpeg -f lavfi -i testsrc2=s=112x64:r=10 -frames:v 20 -c:v libaom-av1 -threads 1 -cpu-used 6 -g 10 \
  -crf 45 -pix_fmt yuv420p10le -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
  -aom-params film-grain-test=2 -bitexact -fflags +bitexact av1.webm
```

The ten frames of `badge.webm` show a moving circle over transparency. Each carries a second lossless
VP9 picture with the opacity of each pixel.

```sh
ffmpeg -f lavfi \
  -i "nullsrc=s=64x36:r=10,format=yuva420p,geq=lum='40+2*X':cb='176-4*Y':cr='64+4*X':a='clip((15-hypot(X-16-3*N,Y-18))*64,0,255)'" \
  -frames:v 10 -c:v libvpx-vp9 -threads 1 -speed 4 -g 5 -lossless 1 -pix_fmt yuva420p \
  -colorspace bt709 -color_primaries bt709 -color_trc bt709 -bitexact -fflags +bitexact badge.webm
```

`x264.mp4` is one second of the same picture at 24 frames a second from x264 (core 165, by way of PyAV 19.1), with
`preset=medium` and `x264-params=keyint=12:qp=48:threads=1`. There is a stray bit after the end of its first picture, as
that encoder often leaves one.

`turn.mp4` contains twenty 112×64 Main 10 HEVC pictures from x265 4.3 via PyAV 19.1. Feed the first two seconds of
`testsrc2=size=112x64:r=10,setsar=1/1,format=yuv420p10le` to `libx265` at 10 fps with frame types unset,
the `hvc1` tag, `preset=veryfast` and these `x265-params` values.

```text
pools=none:frame-threads=1:log-level=error:info=0:keyint=10:min-keyint=10:scenecut=0:b-adapt=0:bframes=3:qp=33:colorprim=bt709:transfer=bt709:colormatrix=bt709
```

The random access picture at 1.0 s precedes the picture at 0.9 s in the file. Decoding from the beginning
shows both. Starting at the second group skips the leading picture.

`photo.jpg` is the first picture of `testsrc=s=160x120`, saved by Pillow 13.0 with `quality=75` and an Exif orientation of 6,
as from a phone that was held upright.

The encryption key is a made-up one that protects nothing.

`hdr-pq.mp4` is one 32×24 AV1 picture, an uncolored 10-bit limited-range ramp with BT.2020
primaries and PQ transfer. It exercises HDR thumbnail selection and PNG signaling. Generated with
FFmpeg using `nullsrc=size=32x24,format=yuv420p10le,geq=lum=128+20*X:cb=512:cr=512`,
`-frames:v 1 -an -c:v libaom-av1 -threads 1 -cpu-used 8 -crf 0 -bsf:v av1_metadata=color_primaries=9:transfer_characteristics=16:matrix_coefficients=9:color_range=tv`.

`avif-primary-red.avif` is a synthetic 32×24 still with one local AV1 item. It is made with
`ffmpeg -f lavfi -i color=c=red:s=32x24:r=1 -frames:v 1 -c:v libaom-av1 -still-picture 1 -pix_fmt yuv420p -color_range pc -colorspace bt709 -color_primaries bt709 -color_trc iec61966-2-1 avif-primary-red.avif`.

`avif-primary-pq.avif` is a synthetic 40×30, 10-bit BT.2020/PQ still. It is made with
`ffmpeg -f lavfi -i 'color=c=0x80a0c0:s=40x30:r=1,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc' -frames:v 1 -c:v libaom-av1 -still-picture 1 -color_range tv avif-primary-pq.avif`.

`heic-primary-ramp.heic` wraps the first x265-coded picture from
`media/codecs/h265/tests/clips/pan420.hevc`, a synthetic 50×34 ramp whose
decoded samples were checked against HM 19.0 by the HEVC decoder tests. The
still has a `mif1` major brand and `heic` compatible brand, one `hvc1` item in
`mdat`, its three parameter sets in `hvcC`, limited-range BT.709 matrix and
sRGB transfer in `nclx`, and a 90° counterclockwise `irot` property.
