#!/usr/bin/env bash
# Build the test clips and print what each stores: corpus.sh <folder for clips> [folder for dumps]
#
# Needs ffmpeg with NVENC, mkvmerge and mkvpropedit. The clips stay out of git. The tests read the
# dumps in media/types/tests/it/raw, so run this only to add a clip or to check those.
set -euo pipefail

clips=$1
dumps=${2:-$1/raw}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$clips" "$dumps"
dumps=$(cd "$dumps" && pwd)
cd "$clips"

ff() { ffmpeg -hide_banner -loglevel error -nostdin -y "$@"; }
# Runs several commands at once and fails if any of them did.
together() {
    local pids=() job
    for job in "$@"; do $job & pids+=($!); done
    for job in "${pids[@]}"; do wait "$job"; done
}
picture=(-f lavfi -i "testsrc2=size=320x180:rate=30000/1001:duration=4")
tone=(-f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4")

bframes() { ff "${picture[@]}" "${tone[@]}" -c:v h264_nvenc -bf 3 -g 48 -c:a aac bframes.mp4; }
hevc() { ff "${picture[@]}" "${tone[@]}" -c:v hevc_nvenc -bf 3 -c:a libopus hevc.mkv; }
# Each frame lasts a little longer than the one before, so no even grid fits.
vfr() {
    ff "${picture[@]}" -vf "settb=1/90000,setpts=3000*N+20*N*N" -fps_mode passthrough \
        -enc_time_base 1:90000 -video_track_timescale 90000 -c:v h264_nvenc -bf 2 vfr.mp4
}
to_matroska() { ff -i bframes.mp4 -c copy from_mp4.mkv; }
merged() { mkvmerge -q -o bframes_mm.mkv bframes.mp4; }
cut_clip() { ff -ss 1.3 -i bframes.mp4 -c copy edited.mp4; }
fragmented() {
    ff -i bframes.mp4 -c copy -movflags frag_keyframe+empty_moov+default_base_moof frag.mp4
}
opus_webm() { ff -i hevc.mkv -map 0:a -c copy opus.webm; }
opus_mp4() { ff -i hevc.mkv -map 0:a -c copy opus.mp4; }
# mkvmerge takes the start code off every frame of MPEG-4 part 2.
stripped() {
    ff "${picture[@]}" -c:v mpeg4 part2.mkv
    mkvmerge -q -o stripped.mkv --compression 0:mpeg4_p2 part2.mkv
    python3 "$here/refill.py" part2.mkv stripped.mkv
}
# Later frames of a laced block have no time once the frame duration is gone.
untimed() {
    mkvmerge -q -o untimed.mkv bframes.mp4
    mkvpropedit -q untimed.mkv --edit track:a1 --delete default-duration
}
# A name this long makes Tracks outgrow its place, so mkvpropedit moves it to the end of the file.
late() {
    mkvmerge -q -o late.mkv bframes.mp4
    mkvpropedit -q late.mkv --edit track:v1 --set "name=$(printf 'x%.0s' {1..20000})"
}
vfr_matroska() { ff -i vfr.mp4 -c copy vfr.mkv; }
# Uncompressed sound with both layouts of its description, sound coded in blocks, and AAC, whose setup
# sits a level deeper than in MP4.
quicktime() {
    ff "${tone[@]}" -ac 2 -c:a pcm_s16le s16.mov
    ff "${tone[@]}" -ar 96000 -c:a pcm_s24le s24.mov
    ff "${tone[@]}" -c:a adpcm_ima_qt ima.mov
    ff "${tone[@]}" -ac 2 -c:a pcm_mulaw ulaw.mov
    ff "${picture[@]}" "${tone[@]}" -c:v mpeg4 -c:a aac aac.mov
}
uncompressed_mp4() { ff "${tone[@]}" -c:a pcm_s16le pcm.mp4; }
compact() { python3 "$here/retable.py" compact bframes.mp4 compact.mp4; }
classic() {
    python3 "$here/retable.py" classic s16.mov s16_classic.mov
    python3 "$here/retable.py" classic ima.mov ima_classic.mov
    python3 "$here/retable.py" classic ulaw.mov ulaw_classic.mov
}
back() { ff -i from_mp4.mkv -c copy back.mp4; }
cut_matroska() { ff -i edited.mp4 -c copy edited.mkv; }
cut_merged() { mkvmerge -q -o edited_mm.mkv edited.mp4; }

together bframes hevc vfr quicktime uncompressed_mp4
together to_matroska merged cut_clip fragmented opus_webm opus_mp4 \
    stripped untimed late vfr_matroska compact classic
together back cut_matroska cut_merged

for clip in *.mp4 *.mov *.mkv *.webm; do
    python3 "$here/raw_dump.py" "$clip" >"$dumps/$clip.txt"
done
