# media

Containers and codecs for audio and video. So far it has the shared types, and Matroska reading and
copying.

> Canonical agent-guidance file; `CLAUDE.md` is a symlink to it. The workspace root
> [`AGENTS.md`](../AGENTS.md) also applies.

## Crates

- `types/` (`media-types`) — packets and track timing as a container stored them: `Packet`,
  `Track`, `Edit`, `Clock`, `Grid`, `DecodeTimes`.
- `containers/matroska/` (`media-matroska`) — reads Matroska and WebM, and copies blocks into new
  files. `Reader` takes bytes at known offsets and gives `Event`s; it asks for headers and never for
  frames. `Writer` takes blocks and other elements as they are stored, and gives the bytes to append
  and, at the end, the few to write over. It does not make blocks from frames yet.

## Rules

- **Store what the file says; derive the rest on request.** A `Packet` holds the stored times.
  Edits, decoder delay and rounding stay on its `Track`. An exact time comes from a call that can
  refuse, such as `Grid::snap`, and never replaces the stored one.
- **Report what the model cannot hold.** A reader that meets an edit at a speed other than 0 or 1,
  encrypted samples, extra block data (VP9 alpha), or more than one codec configuration on a
  track says so. It never drops it silently.
- `#![forbid(unsafe_code)]`, `no_std` with `alloc`, and no I/O in the types or the container cores.
- Sizes, offsets and times come from untrusted files: arithmetic on them is checked or done in
  `i128`, and a result that does not fit is `None`.
- `Track` and `Packet` will gain fields, so they are `#[non_exhaustive]` with a `new`. `Edit` and
  `Packing` stay closed, so that a new variant makes every reader and writer handle it.
- **A container reader does no I/O.** It says which bytes it needs, always from the start of the
  element it is reading, and works from any window that holds them. A fault that loses the place in
  the file is a final error. One that spoils a single value, track or block is reported, and
  reading goes on.
- **A writer refuses what it can't store exactly**, and says why. It never rounds a time or drops
  part of a block, and a refusal writes nothing and leaves it usable. What it writes can be read even
  if the program stops before the end.
- MSRV is 1.100, as for `xml`.
- Codecs are written here from their specifications. Other decoders are used only to check them.
- Standards are pinned in the root `standards.toml`; their text is never committed.

## Testing

`types/tests/it/raw/*.txt` holds the timing fields of small test clips, printed by
`scripts/raw_dump.py`. Expected values come from the original MP4 or the source length, never from
the code under test.

`containers/matroska/tests/it` builds its files byte by byte. Its driver hands every file over whole,
in exactly the pieces asked for, and as a pipe, and expects the same events from each. `copy.rs` there
walks the elements of written files with code of its own, not the crate's.

Run: `cargo test -p media-types -p media-matroska`. To add a clip, or to check the dumps, the
reader and the writer on real files, with ffmpeg (NVENC), mkvmerge and mkvpropedit installed:

```sh
media/scripts/corpus.sh "$TMPDIR/clips"        # build the clips and their dumps
media/scripts/crosscheck.py "$TMPDIR/clips"    # ffprobe, dump, reader and copies must agree
```
