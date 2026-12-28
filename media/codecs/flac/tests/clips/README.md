# Test clips

Each is 0.04 seconds of noise and a tone, in frames of 576 samples or fewer. ffmpeg 9.0.3 made them:

```sh
out="-c:a flac -frame_size 576 -strict -2 -bitexact -fflags +bitexact"
noise="anoisesrc=r=48000:d=0.04:a=0.5:c=pink:seed=1"
pair="$noise,aeval=val(0)+0.4*sin(2*PI*440*t)|val(0)*0.9+0.4*sin(2*PI*440*t)"
apart="$noise,aeval=val(0)+0.3*sin(2*PI*440*t)|val(0)*-0.9+0.4*sin(2*PI*440*t)"
six="$noise,pan=5.1|c0=c0|c1=0.5*c0|c2=0.2*c0|c3=0*c0|c4=0.7*c0|c5=0.1*c0"
ffmpeg -f lavfi -i "$pair" -sample_fmt s16 -compression_level 8 $out stereo16.flac
ffmpeg -f lavfi -i "$pair" -sample_fmt s32 -bits_per_raw_sample 24 -compression_level 12 \
  -ch_mode mid_side $out stereo24.flac
ffmpeg -f lavfi -i "$apart" -c:a pcm_s32le apart.wav
ffmpeg -i apart.wav -bits_per_raw_sample 32 -ch_mode mid_side $out stereo32.flac
ffmpeg -f lavfi -i "$six" -sample_fmt s16 -ar 12340 $out surround.flac
```

In `stereo32.flac` left and right are nearly opposite, so their difference needs 33 bits.
