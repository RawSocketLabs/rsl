# media

Containers and codecs for audio and video. So far it has the shared types, reads and copies Matroska
and MP4, and describes files of either.

> Canonical agent-guidance file; `CLAUDE.md` is a symlink to it. The workspace root
> [`AGENTS.md`](../AGENTS.md) also applies.

## Crates

- `types/` (`media-types`) — packets and track timing as a container stored them: `Packet`,
  `Track`, `Edit`, `Clock`, `Grid`, `DecodeTimes`.
- `containers/matroska/` (`media-matroska`) — reads Matroska and WebM, and copies blocks into new
  files. `Reader` takes bytes at known offsets and gives `Event`s; it asks for headers and never for
  frames. `Writer` takes blocks and other elements as they are stored, and gives the bytes to append
  and, at the end, the few to write over. It does not make blocks from frames yet.
- `containers/isobmff/` (`media-isobmff`) — reads MP4 and MOV, whole or fragmented. Its `Reader` works
  like Matroska's, but the file's tables arrive as one `Samples` per track, or per track of a
  fragment, which then gives its packets one by one. `Index` takes the packets of a new file, all before
  the first byte of it, and gives a `Plan`: how the file starts, and which bytes of the source follow.
  It writes no fragments yet, and copies only tracks of other MP4 and MOV files.
- `media/` (`media`) — the library to use: `media::open` finds out what a file is and describes it the
  same way whichever container it is. It is where files are read, and it depends on the crates above.
- `cli/` (`media-cli`) — the program `rmedia`, a thin layer over `media`. `rmedia inspect` prints a
  `Source`, or JSON from types of its own in `report.rs`. Its README documents every field, and a test
  holds the examples there to what is printed.

## Rules

- **Store what the file says; derive the rest on request.** A `Packet` holds the stored times.
  Edits, decoder delay and rounding stay on its `Track`. An exact time comes from a call that can
  refuse, such as `Grid::snap`, and never replaces the stored one.
- **Report what the model cannot hold.** A reader that meets encrypted samples, extra block data (VP9
  alpha), sample groups, or an atom it does not read says so. It never drops it silently.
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
  part of a block. Atoms that no longer hold and gaps that MP4 can't state are reported. A refusal writes nothing and leaves it usable. What it writes can be read even
  if the program stops before the end.
- **`media` says how it knows.** A length or frame rate is `Declared` by the file or `Counted` from its
  frames. `Source` keeps what the container stores beside the common description, and its fields are
  private so that the two can't drift apart. Damage becomes a `Note`; opening fails only if no track
  could be listed.
- **Text from a file is untrusted.** `Display` escapes what could control a terminal and shortens the rest.
- MSRV is 1.100, as for `xml`.
- Codecs are written here from their specifications. Other decoders are used only to check them.
- Standards are pinned in the root `standards.toml`; their text is never committed.

## Testing

`types/tests/it/raw/*.txt` holds the timing fields of small test clips, printed by
`scripts/raw_dump.py`. Expected values come from the original MP4 or the source length, never from
the code under test.

`containers/*/tests/it` build their files byte by byte. Their drivers hand every file over whole, in
exactly the pieces asked for, and as a pipe, and expect the same events from each. Matroska's `copy.rs`
walks the elements of written files with code of its own, not the crate's.

`media/tests/it` opens the small clips in `media/tests/clips`, as they are and with a few bytes changed;
the README there says how they were made.

Run: `cargo test -p media-types -p media-matroska -p media-isobmff -p media -p media-cli`. To add a clip, or to check the dumps, the
reader and the writer on real files, with ffmpeg (NVENC), mkvmerge and mkvpropedit installed:

```sh
media/scripts/corpus.sh "$TMPDIR/clips"        # build the clips and their dumps
media/scripts/crosscheck.py "$TMPDIR/clips"    # ffprobe, dump, readers, copies and rmedia must agree
```
