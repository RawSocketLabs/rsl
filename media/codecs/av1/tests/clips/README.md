# Test streams

AV1 streams of headers that [`av1check.py`](../../../../scripts/av1check.py) makes up, with everything picked at random that
a sequence or a frame can say. Behind the headers are a few random bytes instead of tiles, so there are no pictures in
them. Each file has several streams one after another.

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
