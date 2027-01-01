# MPEG transport packets

To find a counter gap or inspect a clock in an aligned transport stream, run
this from the workspace root.

```sh
cargo run -p media-mpegts --example list_ts -- recording.ts
```

```text
offset pid counter sequence start payload_bytes pcr_27mhz
0 0x0011 0 First 1 184 -
188 0x0000 0 First 1 184 -
376 0x1000 0 First 1 184 -
564 0x0100 0 First 1 176 18900000
752 0x0100 1 Next 0 184 -
```

Offsets count from the first byte of the file. The clock at byte 564 reads
0.7 seconds. It is a program clock reference, independent of the presentation
time of the picture. A dash means no clock in this packet.

Use `Packet::read` on exactly 188 bytes and keep one `Continuity` for the
stream. Pass it every packet in transmission order. It remembers one packet
per PID. A permitted repeat has the same payload and can carry an updated
clock. Skip its payload. After loss, discard the incomplete unit on that PID
and wait for the next start, which may be in the very packet reporting the gap.

The start flag has different meanings for tables and coded data. For example,
a single AAC payload unit can carry several frames. Counting starts gives the
wrong frame count. The reader exposes the original bytes even for damaged and
scrambled packets. It neither decrypts them nor searches for sync in an
unaligned input. Remove external prefixes and parity before calling it.

## Read a file in windows

For a file of known length, construct `Reader::new(len)` and call
`read(offset, bytes)` with any window. On `Step::Need(range)`, supply
a window containing that range. A large buffer handles many calls.
A pipe can retain the overlap between requests and read only the new bytes.

`Step::Packet` includes the sync byte's offset and a continuity check.
`Step::Skipped` names a malformed packet. Discard any unfinished data on
that PID, or on all PIDs when the sync byte was damaged. The next readable
packet on each affected PID starts a new sequence, even if its discontinuity
flag is set. Recovery requires a full packet after the bad sync byte. With
375 bytes left the reader stops at the first bad packet. With 376 it checks
the next sync byte. Two consecutive sync errors always stop the reader.

The reader requests at most 189 bytes. It uses the extra byte to check the
next sync position after an error. It never scans inside the payload for
something resembling a header.

## Find a program's streams

To see the programs and their clock and stream PIDs at the end of a file,
run the following command. Numbers are decimal, except for stream types.

```sh
cargo run -p media-mpegts --example list_programs -- recording.ts
```

```text
transport 1 version 0
program 1 map 4096 clock 256
  pid 256 type 0x1b
  pid 257 type 0x0f
```

Here program 1 carries AVC video and ADTS audio. The clock and video share
PID 256. Follow the [example](examples/list_programs.rs) to report damage
while keeping the last complete directory. A missing map means the program
was listed but its current definition never arrived on the expected PID.

Feed each packet and its continuity result to `Reader::update_programs` or
`Continuity::update_programs`. Read `entries()` on `Change::Association` and
`map(number)` on `Change::Map`. The observer sees every replacement, even
when two versions arrive in a single packet. Newly assigned map PIDs get
fresh counters. Continuing assignments keep their partial sections. A change
of transport ID leaves only the directory's packet history intact.

`Programs::push` collects the events for callers that manage continuity
themselves. Lookups after it returns see the final state of the packet.
`finish()` reports incomplete data and leaves the current maps available.
Use a fresh `Programs` when switching files. `all_mapped()` tells you when
a nonempty directory has current maps for every program.

## Inspect individual table sections

Use `Sections::new(Packet::PAT)` to follow the program association table.
Give `push` the packet and its result from `Continuity::check`. A single
packet can yield more than one result. At the end call `finish` to detect
an incomplete section.

1. Collect all current sections of the same transport ID and version, from
   zero through `last()`. Keep the previous table until the set is complete.
2. Look up a program number in `entries()`. Number zero is network
   information. For each map PID of interest, create another `Sections`.
3. Match the current map by program number as well as PID. Read the clock
   PID with `pcr_pid()`, and each element's PID, stream type and descriptors
   with `streams()`. Private stream types can need a descriptor to identify
   their codec.

`Section::read` accepts a complete PAT or PMT section of up to 1,024 bytes.
It checks the CRC and the lengths of unknown descriptors, preserving all
bytes. A private section sharing a map PID can be up to 4,096 bytes.
The reader checks its CRC when present and returns the whole section as
`Section::Private`. Each `Sections` holds at most one unfinished section. It skips
duplicates, discards partial data on loss and resumes at a known pointer.
The [crate examples](src/lib.rs) show the packet and section calls.

## Extract one audio or video stream

After finding PID 256 with `list_programs`, run the following command in
Bash to copy its elementary stream. Choose an unused output name. The
subshell enables `noclobber` to protect an existing file.

```sh
(set -o noclobber && cargo run -q -p media-mpegts --example extract_pes -- recording.ts 256 > picture.h264)
```

The example writes clear payload bytes to stdout and the transport offset,
stream ID and stored timestamps to stderr. A dash means that timestamp was
absent. It stops at the first error on the selected stream. Discard partial
output if it fails. Use a name appropriate to the stream type. For PID 257
in the example above, the output would be ADTS audio.

In Rust, call `Pes::new(pid)` and pass each packet and its continuity result
to `push`. Consume all results, including those after an error. If a damaged
PES ends just as the next one starts, the same call reports both. A header
event owns at most 264 bytes. Data events borrow the tail of the transport
packet. The end event closes a declared payload or marks the start of a new
one. At EOF use `finish()` to check for truncation. Video can omit the length,
so EOF alone cannot establish that the last picture is complete.

The reader handles stream IDs 0xc0 through 0xef. Each PTS or DTS is an
unsigned 33-bit count at 90 kHz. For audio the PTS belongs to the first
access unit starting in the PES, after any continuation of an earlier frame.
For MPEG-2 video it belongs to the unit containing the first picture start
code that begins here. The parser leaves DTS inference and clock unwrapping
to the caller.

## Write an H.264 transport stream

Use `AvcMuxer` for one video program. Give it complete Annex B access units
in **decode order**. The first must be a random access point. Include a
four-byte start code and access unit delimiter first in each picture, then
every parameter set needed from each random access point onward before its
first use. The caller verifies the picture boundaries and marks independent
pictures. Supply the profile, constraint flags and level for the entire
stream. When all SPS values agree, take the three bytes after the SPS NAL
header. The PMT permits still pictures. AVC 24-hour pictures are excluded.

The PMT carries the AVC timing and HRD descriptor without timing values.
Include `num_units_in_tick` and `time_scale` in the stream's VUI when
successive non-still pictures in **presentation order** are over 700 ms
apart or when HRD parameters set `low_delay_hrd_flag` to 1. Check this
separately from DTS spacing, since pictures can be reordered.

```rust
use media_mpegts::{AvcAccessUnit, AvcMuxer};

fn write_video<'a>(
    pictures: impl IntoIterator<Item = AvcAccessUnit<'a>>,
    mut out: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    // For a Constrained Baseline stream at level 3.0.
    let mut mux = AvcMuxer::new([66, 0xc0, 30]);
    for picture in pictures {
        for packet in mux.packets(picture)? {
            out.write_all(&packet)?;
        }
    }
    out.write_all(&mux.finish()?)?;
    out.flush()?;
    Ok(())
}
```

Keep PTS and DTS on the same unwrapped 90 kHz clock. One example at
30000/1001 fps starts with DTS 18000, 21003, 24006 and PTS 24006, 33015,
27009. The first clock reference is at zero. Only the output fields wrap.
Each DTS step must be 1 to 63000 ticks, and each PTS must be at or after
its DTS. To move a timeline, shift both clocks by the same amount.

Program 1 uses PID 0x1000 for its map and 0x0100 for both PCR and video.
Each access unit starts a PES. It carries a length when that fits in 16 bits.
The first packet carries a clock 200 ms ahead of decoding. The writer inserts
clock-only packets for gaps over 100 ms. Append the packet from `finish` even
for one picture. Drain each iterator before asking for the next one.

For byte-range delivery, call `packets_before_pat()` on the iterator before
draining it. At a random access point it returns the number of clock-only
packets that belong at the end of the preceding range. The next two packets
are the PAT and PMT. A periodic table pair alone does not imply random access.

This is variable-rate file output. Transmission pacing, decoder buffer
verification, additional programs and audio multiplexing are outside this writer.

## Specification

The workspace pins the open August 2023 edition of ITU-T H.222.0. To read the
packet and adaptation field definitions locally, use `stds show itu-t-h222-0
2.4.3.2` through `2.4.3.5`. Program tables are in 2.4.4 and the CRC in
Annex A. See the [standards catalog](../../../standards.toml)
for the source and digest.
