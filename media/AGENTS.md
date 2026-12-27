# media

Containers and codecs for audio and video. Only `media-types` exists so far.

> Canonical agent-guidance file; `CLAUDE.md` is a symlink to it. The workspace root
> [`AGENTS.md`](../AGENTS.md) also applies.

## Crates

- `types/` (`media-types`) — packets and track timing as a container stored them: `Packet`,
  `Track`, `Edit`, `Clock`, `Grid`, `DecodeTimes`.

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
- MSRV is 1.100, as for `xml`.
- Codecs are written here from their specifications. Other decoders are used only to check them.
- Standards are pinned in the root `standards.toml`; their text is never committed.

## Testing

`types/tests/it/raw/*.txt` holds the timing fields of small test clips, printed by
`scripts/raw_dump.py`. Expected values come from the original MP4 or the source length, never from
the code under test.

Run: `cargo test -p media-types`. To add a clip or check the dumps, with ffmpeg (NVENC), mkvmerge
and mkvpropedit installed:

```sh
media/scripts/corpus.sh "$TMPDIR/clips"        # build the clips and their dumps
media/scripts/crosscheck.py "$TMPDIR/clips"    # compare every packet with ffprobe
```
