# media

Containers and codecs for audio and video. So far it has the shared types, reads and copies Matroska
and MP4, describes files of either and of Ogg, FLAC, WAV, JPEG and PNG, makes new files from parts of them, converts
FLAC files, WAV files, Opus in Ogg files, and tracks of FLAC, Opus or PCM to WAV, FLAC or Ogg Opus, encodes video as H.264 or AV1,
and makes thumbnails of video and images.

> Canonical agent-guidance file; `CLAUDE.md` is a symlink to it. The workspace root
> [`AGENTS.md`](../AGENTS.md) also applies.

## Crates

- `types/` (`media-types`) — packets and track timing as a container stored them: `Packet`,
  `Track`, `Edit`, `Clock`, `Grid`, `DecodeTimes`. `Pcm` describes uncompressed samples. `Segments` holds
  byte ranges and cumulative presentation ends. `media-isobmff` re-exports both segment types.
- `containers/mpegts/` (`media-mpegts`) — reads transport packets (H.222.0). `Packet` borrows exactly 188
  bytes. Its adaptation field keeps the clock references, splice information and private data. `Continuity`
  checks packet counters per PID and separates retransmissions from gaps. Neither one infers frame boundaries.
  `Sections` reassembles PAT and PMT sections for one PID. `Section::read` checks the CRC and preserves the
  original bytes of each section, including unrecognized descriptors. `Programs` tracks the active directory
  and maps. An incomplete replacement leaves the last complete table available. Use
  `Reader::update_programs` or `Continuity::update_programs` for broadcasts that can change. These retain
  counters across continuing assignments and report each update before the next section takes effect.
  `Pes` streams borrowed payload fragments from a chosen audio or video PID. It stores at most a split header and keeps the
  original PTS and DTS separate. These are PES boundaries, which need not coincide with frame boundaries.
  `Reader` requests aligned packets in order. After one bad sync byte it checks the next position before
  resuming, and reports that all partial data may have been lost. In the `media` facade, `Stored::MpegTs`
  keeps the first directory and maps found within 16 MiB. Track indices follow first appearances of
  elementary PIDs in program order. Opening the file derives no timing or frame properties from PES.
  `Source::elementary` replays the full transport into a bounded scanner, first validating program and
  PES continuity and counting bytes, then writing just the payload on a second pass. A valid unbounded
  video PES at EOF does not establish that its last picture is complete.
  `AvcMuxer` emits a variable-rate single-program transport, one PES per complete Annex B access unit.
  Feed pictures in decode order on an unwrapped 90 kHz clock, drain each iterator, then append the
  final PCR packet from `finish`. The muxer owns the packet counters and table schedule, with no I/O.
  `Container::MpegTs` copies one complete MP4 or QuickTime `avc1` track. `remux/transport/timing.rs`
  checks exact 90 kHz timing in both orders and `avc.rs` checks picture boundaries, sequence activation
  by buffering periods and slices, and Annex B framing. A standalone buffering period can precede a
  leading x264 identification message on output. The driver writes packets to a temporary file during
  planning. `Prepared` keeps
  a remux distinct from a video encode even though both replay from a spool.
  `Plan<Container>::send_mpeg_ts` schedules groups of whole transport packets from this spool.
  `send_mp2t` adds RTP/AVP MP2T framing on the same schedule. Two bounded readers scan
  clocks and copy packets. `plan/mp2t/clock.rs` interpolates from the last byte of each PCR base
  (offset 10 in its packet) under H.222.0 §2.4.2.3. The RFC 2250 timestamp applies to the
  group's first transport byte. Only a successful callback advances `rtp::Sender`.
  `Selection::prepare_h264` shares the AVC sample checks and produces a separate `AvcStream`.
  Its private spool stores one length, DTS, PTS, duration and Annex B picture per record.
  `send_h264` schedules by decode time and byte position, stamps by presentation time and
  marks just the last packet of each access unit. MPEG-TS clock lead and the 700 ms interval
  restriction apply only to program output.
  Before AVC delivery to MPEG-TS, RTP or DASH, check the original sample ranges
  against the top-level media data and bound their total by the combined body
  size. Reject track and fragment protection metadata even on a plain `avc1`
  entry. AAC shares the same protection check in `Mp4::clear_sample_count`.
  `Selection::prepare_aac` in `media/src/remux/aac.rs` accepts a continuous MP4 AAC-LC
  track at 44.1 or 48 kHz. It retains the complete codec setup and sends a single raw
  access unit per marked AAC-hbr packet. The edit and shortened last sample duration
  jointly determine the hidden samples. Require `include_trimmed` before sending them.
  Refuse disabled tracks, unplaced nonzero starts, sample encryption signals, auxiliary
  data, conflicting `mdhd`, `tkhd`, `mvhd` or `mehd` durations, any `iTunSMPB`
  marker in `moov` and separate metadata outside it. Check each sample against the
  top-level media data bodies retained in `Mp4` and cap the cumulative payload
  at their total before staging. Inspection continues without this index beyond
  65,536 nonempty bodies.
  `Selection::prepare_opus` in `media/src/ogg/stream.rs` stages a complete Ogg Opus
  track for direct RTP. It checks every packet and page position without the recovery
  heuristics used for decoding. Each packet gets its own timestamp on the 48 kHz
  clock. Sending samples hidden by pre-skip or end trimming requires `include_trimmed`.
- `containers/matroska/` (`media-matroska`) — reads Matroska and WebM, and copies blocks into new
  files. `Reader` takes bytes at known offsets and gives `Event`s; it asks for headers and never for
  frames. `Index` takes the blocks of a new file, all before the first byte of it, and gives a `Plan`: which
  bytes are new, and which of the source go between them. `Writer` needs only one block at a time, and gives
  the bytes to append and, at the end, the few to write over. Both put blocks where `layout.rs` says and
  rewrite them with `moved.rs`, so they make the same Clusters. `Index` also makes blocks from frames of other
  files (`add_packet`), for tracks that a `NewTrack` describes. `Video::alpha_mode` says whether the codec
  addition carries transparency. `Element::codec_addition` borrows it from a supplied `BlockAdditions` body.
- `containers/isobmff/` (`media-isobmff`) — reads MP4 and MOV, whole or fragmented. Its `Reader` works
  like Matroska's, but the file's tables arrive as one `Samples` per track, or per track of a
  fragment, which then gives its packets one by one. `Index` takes the packets of a new file, all before
  the first byte of it, and gives a `Plan`: how the file starts, and which bytes of the source follow.
  With `Index::fragmented` they go into fragments, each of them final once the next one starts (`moof.rs`,
  and `part.rs` for one track's share). `Index::finish_streaming` writes a zero-duration initialization
  section for byte-range delivery and returns segment ranges with cumulative presentation ends.
  `NewTrack` describes a track from some other kind of file.
  `Entry::audio_specific_config` checks for a single self-contained MPEG-4 audio
  configuration before signaling it to a receiver. `decoder_setup` is for inspection.
  `Movie` keeps `mvhd` and `mehd` durations separate. `Track` keeps both `tkhd`
  and `mdhd` durations. `Track` and `Samples` flag `senc` and `seig` independently
  of the sample entry, without deciding which samples are encrypted.
- `containers/wav/` (`media-wav`) — reads WAV, RF64 and BW64, and writes WAV, or RF64 where a file is too long for
  that. Its `Reader` tells what the samples are and where, and never asks for them. Sizes in WAV files are often
  wrong, so `reader.rs` holds all rules for what is meant, and says of each file how its size goes with
  what is there (`DataLength`). A `Layout` is told how many samples there will be, so it gives a header that
  holds from the first byte on, and makes the bytes of samples that come one slice for each channel.
- `containers/ogg/` (`media-ogg`) — reads Ogg (RFC 3533). Its `Reader` gives pages with the packets that end on them,
  joined across pages. It retains up to 524,288 ranges in unfinished packets across all streams.
  Only the checksum tells whether a page is one, so it asks for all bytes
  of a file, and `Reader::ends` tells how long the streams are from the last part alone. It knows no codecs, so what a
  page's position means is up to the caller. A `Writer` takes one page of complete packets at a time,
  from one logical stream. The caller gives the position and chooses the last page with `finish`.
- `codecs/flac/` (`media-flac`) — decodes and encodes FLAC (RFC 9639). A `Decoder` turns one frame into a `Block` of
  samples, either from a packet that has to be all of it or from the start of a stream. `Setup` reads what
  comes before the frames in a file, which Matroska's description of a track is too, and MP4's once `fLaC`
  is put in front. It checks both checksums of a frame, and leaves to the caller the MD5 of all samples, gaps
  between frames, and what to do if frames differ in rate or channels. An `Encoder` takes blocks of 4096
  samples and gives a frame for each. It tries the fixed predictors and one with factors of its own
  (`encoder/linear.rs`), and for stereo all four ways to store it. It computes with nothing but sums, products
  and quotients of `f64`, so that every machine makes the same file, and a test holds the sum of some.
- `codecs/opus/` (`media-opus`) — reads Opus packets (RFC 6716 section 3) and the header of a stream (RFC 7845
  section 5.1), and decodes packets (RFC 6716 section 4). More than two channels need several streams, and
  then a packet has one for each, which `decoder.rs` takes apart before it decodes any. `range.rs` takes symbols out
  of a frame, and `stream.rs` decides which part decodes it, and how one goes over to the other. In `silk/`,
  `frame.rs`, `lsf.rs` and `pulses.rs` read what a frame has, `lane.rs` makes the sound of a channel, `stereo.rs` left
  and right, and `resampler.rs` 48,000 samples a second. All of that is whole numbers, and has to be the same as in
  libopus up to the last bit, even where sums overflow. In two places, which only damage and lost packets lead to,
  the code in RFC 6716 does something else than libopus 1.6, and libopus is right. In one, where sound gets louder again
  after a gap (`Energy::fade_in`), it is libopus that clicks, and this crate does not. In `celt/`, `energy.rs` has how
  loud each band is, `allocation.rs` how many bits it gets, `bands.rs` and `pulses.rs` its shape, `mdct.rs` turns that
  into sound, and `filter.rs` does the rest. Encoder and decoder have to agree on all numbers up to the last bit of a
  frame, so the order of what is read and rounded there is the reference decoder's. `Decoder::final_range` tells
  whether they do. The sound of CELT may differ a little. Both folders have a `loss.rs`, which makes up sound for
  empty frames the way libopus 1.6 does, as the RFCs leave that open: from the last period of the voice in SILK, and
  from one that `celt/period.rs` looks for in CELT, with noise after a while. `Block::concealed` says how much of a
  packet was made up. In SILK that is the same as in libopus, too. In CELT it depends on the last digits of the
  samples before, so two builds of libopus don't agree on it either.
  `celt/encoder.rs` takes 960 mono or stereo samples per channel at 48 kHz and writes a full-band CELT
  packet at a constant bit rate. It keeps the last 120 samples for the next transform, including at
  the end. Save `Encoder::head().write()` and the padding from `Encoder::finish`. The range encoder
  writes symbols from one end and raw bits from the other. The forward MDCT shares the FFT with the
  inverse. A sharp attack uses eight 2.5 ms transforms to limit sound before the attack. Both
  directions use the same level predictors, band allocation, pulse costs and integer gain splits.
- `picture/` (`media-picture`) — a decoded `Frame`: planes of `u8` or `u16`, and a `Format` that says what they are.
  The filters of a video decoder were measured up to three times as fast on `u8`, so there are two types, and `Picture` is either.
  A frame knows which part of it is shown. Colors are the numbers of H.273, as files store them, and only
  `Color::completed` guesses the ones that are missing. Planes stay as the stream has them. Only what makes red, green
  and blue uses `Layout::Rgb`. `Picture::rendered` (`render/`) does: it averages light, not values, over the area of each
  new sample. The curves of video count as that of sRGB, so samples look as nearly all programs show them. There is no
  tone mapping, so HDR only becomes the same HDR. How opaque a picture is comes as a gray picture of its own. Light is
  weighted by it as it is read (`Renderer::hide`), and divided by the sum of it at the end or laid over white.
  `Picture::sample_bytes` counts hidden edges when budgeting a second decoder. `try_into_alpha` reuses a uniquely
  owned first plane as a full-range mask without changing its samples.
  `Color::of_profile` (`profile.rs`) compares an ICC profile with the primaries and curves that rendering knows, and
  leaves what is not nearly the same unknown. It doesn't make rendering work with any profile.
- `codecs/h264/` (`media-h264`) — takes H.264 (ITU-T H.264) apart into units, and reads parameter sets (`sequence_set.rs`,
  `picture_set.rs`) and headers of slices (`slice.rs`). `Unit::sei` checks SEI message lengths and reads
  the buffering period sequence identifier and single-message user UUID without interpreting decoder delays. `Sets` keeps a picture parameter
  set as bytes until a slice needs it, as where that ends depends on the sequence, which can come later or change.
  What the standard forbids is an error, but for numbers of the usability information that mean "unknown" in practice.
  Slice groups, SP and SI slices and data partitions are refused by name (`Feature`). Doc comments have the names
  that the standard uses, in brackets. `Decoder` (`decoder/`) decodes I, P and B pictures. Its `Reader` takes
  each number of a macroblock from a `Source`: codes (CAVLC) or contexts (CABAC, `arithmetic.rs`).
  `macroblock/inter.rs` finds out where its blocks come from (`motion.rs`), and `compensate.rs` gets them from there.
  In frames with pairs of macroblocks that can be fields (MBAFF), `macroblock/near.rs` says which ones are next to each
  other, and field macroblocks have reference lists of their own.
  In B slices, blocks can also move like those around them, or like those of another picture (`macroblock/direct.rs`).
  It smooths the edges of a picture once all of it is there, as prediction needs the samples as they were before
  (clause 8.3). `Kept` (`kept.rs`) has the pictures that others need or that are not shown yet, and `order.rs` says when
  that is. A `Slice` that can't be decoded still changes what is kept, as its header says, so that later ones
  find the right pictures. What is missing is gray, and the picture says that it is damaged, like all that depend on it.
  Where the header itself is lost, all pictures before it are doubtful to those after it.
  FFmpeg differs from the standard in some places, which `h264pictures.py` names and steers clear of.
  `Encoder` writes Constrained Baseline pictures. `encoder/prediction.rs` chooses among 16×16 luma
  and 8×8 chroma predictions. With a key interval above one, `encoder/motion.rs` tries the previous
  reconstruction too, using the decoder's quarter-sample filters and skip predictor. Only a complete
  sample replaces the reference picture. The forward transform in `encoder/transform.rs` uses the decoder's
  scales and reconstructs its exact pixels before the next prediction. `encoder/residual.rs` writes
  CAVLC with the decoder's tables. A count or size that won't fit triggers coarser quantization
  before any output is replaced.
- `codecs/h265/` (`media-h265`) — reads H.265 (HEVC) units from Annex B byte streams or packets with explicit
  lengths. `Unit` borrows the original bytes and checks the header. `Unit::payload` removes escape bytes on
  request. `Setup` checks the arrays in MP4's `hvcC` and Matroska's `CodecPrivate`, keeping their order and
  completeness flags. `VideoSet` reads the layer sets, clock and buffering limits. `SequenceSet` reads the coded
  dimensions, block sizes, scaling lists, reference pictures, VUI and range extension. `SequenceSet::format`
  applies the conformance window in luma units. The optional display window is relative to that result.
  `PictureSet` reads the picture tools without requiring a sequence first. `PictureSet::grid` checks the
  pair and derives tile boundaries for `Grid::tile_scan` and `Grid::raster`. `Sets` accepts the parameter
  sets in any order. Resolve a picture ID at use time so replacements and invalidations take effect.
  `Sets::slice` reads a slice segment header, including predictions and filters for independent segments.
  Entry points are byte positions in both the stored unit and the unescaped payload. Dependent segments
  leave inherited fields to the caller.
  `Decoder` reconstructs base-layer I, P and B pictures, including dependent segments, wavefronts,
  tiles, PCM and range extension tools. `decoder/segments.rs` carries adaptive state across subsets.
  `tree.rs` reads coding units and transform blocks. `intra.rs` predicts from neighbors. For inter
  prediction, `inter.rs` reads partitions, `motion.rs` selects predictors and `interpolation.rs`
  filters and weights reference samples. `residual.rs` and `inverse.rs` recover corrections.
  `deblock.rs` runs before `sao.rs`. `buffer.rs` retains references and releases complete pictures
  in display order. Drain `next_picture` after each unit and again after `finish`. An EOS ends
  prediction, but the next random access point can still discard delayed output. Separate colour
  planes, multilayer, 3D and screen content extensions are unsupported.
- `codecs/av1/` (`media-av1`) — takes AV1 apart into units (`unit.rs`), and reads the headers of sequences (`sequence.rs`)
  and frames (`frame/`). `Units::new` reads low-overhead streams and `Units::annex_b` reads length-delimited ones.
  `Setup` reads the AV1 configuration in MP4 or Matroska. `Units::colors` reads through the first header's
  color range for the codec string. A copy checks the framing of all units, and decoding checks the complete header.
  `Decoder` (`decoder.rs`) makes pictures in display order, by default the best spatial layer at each moment.
  `Decoder::all_layers` gives every shown picture in the first operating point. `tile/grain.rs` adds film grain
  to a separate display picture, leaving the samples used for prediction unchanged. Missing areas stay gray.
  `tile/` decodes a tile block by block. `block.rs` and those next to it read what a block says, `coefficients.rs` the
  values of its transforms, `around.rs` and `predict.rs` predict its samples, and `steps.rs` and `inverse.rs` turn the values
  into what is added to them. `motion.rs` predicts where a block is copied from and checks the source against the tile
  boundaries and decoding order. `tile/reference.rs` keeps pictures, probabilities, segments and motion in eight slots.
  `select.rs` reads the references of each block, `stack.rs` finds candidates among its neighbors and `temporal.rs`
  projects motion from earlier frames. `inter.rs` makes predictions with `interpolate.rs`, `warp.rs` and `overlap.rs`
  and combines them with weights from `mask.rs`.
  `tile/filters/` smooths edges, reduces ringing, widens the picture and restores detail.
  It keeps rows around stripe boundaries as they were before CDEF. A frame with missing blocks still gets widened,
  with gray for the lost parts, and skips the filters that need those blocks. `Headers` (`headers.rs`) keeps the header
  of the frame in each of the 8 slots, as later headers build on it. A header that can't be read empties the slots that its
  frame was to go to, so that nothing builds on what was there before without a word. `Again` is an earlier frame that is
  shown now. Doc comments have the names that the standard uses, in brackets. Numbers of frames
  (`current_frame_id`) are read but not checked. `TileList` reads borrowed entries with source and destination
  coordinates. `Decoder::camera` checks a camera header and decodes individual entries against external anchors.
  Each result contains just that tile. The caller keeps all other output cells intact.
  `Encoder::new` writes 8-bit 4:2:0 video at a fixed quantizer index. `encoder/header.rs` writes the AV1
  configuration and the sequence and frame OBUs. `tile/encode/` uses the decoder's probability tables,
  scan order and contexts to write one tile, or two columns at the width or area limit. An 8×8 block predicts from the mean of its neighbors
  in a keyframe. With `key_interval` above one, `tile/encode/motion.rs` predicts each intervening block
  from the preceding reconstruction. It searches up to 16 luma samples along each axis, uses the
  decoder's interpolation for chroma, and writes a vector only when neither zero nor the first spatial
  candidate fits. Blocks with no residual skip all transforms. The encoder stores reversible 4×4
  transforms at index zero (`Encoder::lossless`). At higher indices,
  `tile/encode/cosine.rs` quantizes an 8×8 luma transform and 4×4 chroma transforms, then uses the
  decoder's inverse transform to reconstruct the prediction edges. The container supplies timestamps.
  The `av1_encode` example adds temporal delimiters for a raw OBU stream.
- `codecs/vp9/` (`media-vp9`) — `Frames` splits a packet using its superframe index. `Headers` reads each frame
  in coding order, including hidden ones, and remembers the description in each of eight slots. Reading a frame
  that shows an earlier one leaves the decoding history intact. `Tiles` gives each tile and its position.
  `Frame::coding` reads the compressed header, including its updates to probabilities. `boolean.rs` implements
  the arithmetic decoder. `vp9tables.py` regenerates `defaults.rs` and `tables.rs` from the pinned standard.
  `Decoder` decodes keyframes, intra-only and inter frames, including hidden ones, and shows pictures again from a slot.
  `block.rs` divides a tile into blocks. `intra.rs` predicts from adjacent samples. For inter blocks, `references.rs`
  chooses one or two pictures, `motion.rs` finds motion vectors and `inter.rs` filters and blends reference samples.
  `coefficients.rs` and `inverse.rs` compute the differences. `filter.rs` smooths edges after all tiles are complete.
  A failed frame leaves the saved pictures, probabilities, segment map and motion unchanged.
- `codecs/png/` (`media-png`) — an encoder of PNG images from a gray or RGB `Picture`. It converts nothing: another
  layout or depth is an error. How opaque it is comes as a gray picture of its own. Each row gets the filter that leaves
  the smallest numbers (`filter.rs`), and `compression` does the rest. sRGB is written as an `sRGB` chunk, other known
  colors as `cICP`, and unknown ones not at all.
  The decoder makes bytes of the rows (`lines.rs`), and `canvas.rs` puts them where they belong, after making gray or RGB of
  fewer bits and of tables of colors. `header.rs` keeps what the chunks before the image say. Alpha is a picture of its own
  and never applied. What is wrong before the first row is an error, and after it `is_damaged`. `Info` (`info.rs`)
  starts with the same code as the decoder (`Start`), so both say the same of a file. It also has the profile and Exif, unread.
- `codecs/jpeg/` (`media-jpeg`) — an encoder of baseline JPEG images from a gray or RGB `Picture` with 8 bits. It turns the
  colors into those of the file (`planes.rs`) and blocks into waves (`transform.rs`), both in whole numbers, so that a file
  is the same on every machine. What has to be written is collected first (`tokens.rs`), because the codes are made for the
  image (`codes.rs`). The steps for each quality are those of libjpeg (`tables.rs`).
  The decoder gives the planes of the file as they are. `Image` in `decoder.rs` keeps what the segments say (`segments.rs`,
  `header.rs`), and `scan.rs` decodes the data, for progressive images with `finer.rs`, which keeps their numbers until
  the last scan. A sequential scan counts as one that has all bits of all numbers, so one rule in `header.rs` says which
  scan can follow. There is also one rule for what is wrong: before the first block is decoded it is an error, and after
  it `is_damaged`. `Info` (`info.rs`) reads up to the first scan, and what can be decoded has the same format there. It
  also has Exif and the profile, put together from its parts but unread.
- `media/` (`media`) — the library to use: `media::open` finds out what a file is and describes it the
  same way whichever container it is. It is where files are read and written, and it depends on the crates
  above. A `Selection` says what to take of a `Source`. For MP4, `Splice` works out which packets and edits
  that is, without I/O. For Matroska, `Remux` goes through the blocks of the file. For a range of time it
  does so twice: `Survey` first notes when every block is on, and then decides, without I/O, which to take.
  What kind the new file is decides which of the two it goes through: an MP4 file is looked at as the Matroska
  file it would become (`remux/from_mp4.rs`), and the other way round (`splice/from_matroska.rs`). A new MP4 file
  with fragments goes through `Splice`, which asks the `Survey` which pictures to take
  (`splice/in_fragments.rs`). A `Plan` holds the outcome, prints it and carries it out. `Plan<Container>` is one
  whose file has no name yet, so it can't be run, but it can be written to a pipe. What comes from one is stored
  first (`origin.rs`), and is then read as any file is.
  `Hls` (`delivery.rs`) defaults to fragmented MP4 with `Index::finish_streaming`. `Hls::mpeg_ts` observes the
  normal transport copy and starts ranges at the tables before IDRs where decode and presentation order
  both permit a boundary. Clock-only packets before those tables stay with the previous range.
  Both paths round cumulative boundaries once for the `hls` formatter. `HlsPlan` keeps the exact boundaries
  and media plan. `media_name()` gives the relative URI for callers writing their own files. Directory output
  stages both files in a private sibling directory and publishes the complete package with an exclusive rename.
  `Dash` (`delivery/dash.rs`) builds a separate fragmented MP4 index per complete AVC or AAC track.
  `remux/transport/fragments.rs` checks the original clocks and edits, then the planned samples, sync
  flags, IDRs, byte ranges and presentation slots. Keep every validated packet, including AAC priming.
  In paired output, apply a constant shift to each track so the first picture and first audible sample
  coincide on both clocks. Omit MP4 edits and use MPD presentation offsets. Segment ends count from
  the first coded timestamp. `DashTrack::playback_span` excludes priming and padding and precedes
  clipping the shared Period to the shorter track. Both final frames must overlap the Period.
  `DashPlan::write` opens one file at a time and the manifest last. Directory output shares the HLS
  staging and exclusive rename.
  A `Conversion` is the same for sound that is decoded. It goes through the source twice: once to find out how
  long the new file will be and what is wrong with it, and once more to write. `conversion/frames.rs` finds the
  frames that can be decoded, and `conversion/timeline.rs` says, without I/O, where each belongs and what of it to
  take. Tracks go through `conversion/sequence.rs`. How an Opus packet sounds depends on those before it, so after a jump
  `conversion/opus.rs` starts a second earlier. The 80 ms of RFC 7845 are not enough: with libopus, too, music is
  still off by up to a tenth then, and speech by more. An Ogg file only says when the last packet on each page is
  over. `splice/from_ogg/timeline.rs` works out, without I/O, when each one plays, so that the rest is as for a track.
  For Ogg Opus output, `conversion/form/opus.rs` computes the exact byte count and last granule
  from the chosen bitrate and the encoder's pre-skip. It buffers a block and up to a second of
  packets. The last page carries the trim, even when flushing produces two packets on different
  pages. A plan keeps its randomly chosen serial for every write. For inputs from 8 to 384 kHz
  other than 48 kHz, `conversion/form/opus/resample.rs` uses a centered windowed sinc filter.
  Keep the source sample count for the second pass and the output count for the page positions.
  The output length rounds once for the whole selection. Silence advances the same clock.
  `Selection::subtitles_as` exports one Matroska `S_TEXT/UTF8` or `S_TEXT/WEBVTT` track. `subtitle.rs`
  scans the segment once to plan and again to write. `subtitle/cues.rs` validates
  framing, subtracts the codec delay and clips each cue to the requested range.
  Use the stored block duration even when the next cue begins before this one ends.
  For native WebVTT, `subtitle/webvtt.rs` restores the header, comments, cue IDs and settings
  from the track and its block additions. Inline timestamps are relative to the original
  block start. Reject a cut that strands one outside a retained cue. Cap cue ID storage
  by both count and bytes. The references are `ietf-cellar-codec` sections 5.2 and 5.4
  and `w3c-webvtt` section 4.
  For MP4 `tx3g`, `subtitle/timed.rs` checks local sample extents and applies the track edit
  before clipping to the selection. An empty string clears the display. Reject overlapping
  samples, edits with multiple play intervals and per-sample modifiers. `timed/sample.rs`
  counts bytes before decoding UTF-8 or BOM-marked UTF-16. See `etsi-ts-126-245` sections
  5.1, 5.11, 5.13 and 5.15–5.17.
  `H264` and `Av1` encode a video track into MP4 or Matroska. AV1 also writes WebM.
  `H264::width` and `Av1::width` cap the visible width. Check for changes to the source
  format before resizing. `video/resize.rs` averages by area on the luma grid, using
  the chroma sample position and rounding once to eight bits. Leave a frame alone
  when it already fits and the sample depth and metadata match.
  `video/encoder.rs` starts the chosen encoder when the first picture sets the format. Only H.264
  chooses a level from the timing. `video/timeline.rs` uses the edits and presentation
  times of a `Splice` to map packet numbers to new timestamps. `video/decode.rs` carries those numbers through
  picture reordering. In plain MP4, when a cut makes the first interval too short
  for any H.264 level (H.264 A.3.1), keep the coded duration and play only the wanted
  part, followed by a second edit at a new keyframe. Apply that extra time only to
  stored video timestamps, leaving the audio queue on the movie timeline.
  `video/output.rs` indexes the encoded samples in temporary storage. The `Plan` reads
  from there and checks the original source again before publishing the result.
  `H264::copy_audio` and `Av1::copy_audio` use the same selections and edits as MP4 remux. `splice/audio.rs` orders
  audio packets by decode time across tracks. The driver interleaves them with the encoded
  pictures in the same temporary file. Reject gaps, duplicate times and multiple play intervals before
  queuing sound. An initial empty edit can make playback outlast the stored packets. In cuts to
  unfragmented MP4, `Take::cover_delay` keeps the minimum extra packets needed by players that
  clamp to the stored duration. If that would hide more than 250 ms after the cut or the packets
  are unavailable it leaves the edit alone and reports `Caveat::AudioEnd`.
  A `Thumbnail` is a picture of a video. A `Shot` says which, and planning it makes the whole PNG or JPEG file, so that what is
  printed is what will be written. `thumbnail/reel.rs` says, without I/O, which picture is on at a time, given the packets
  and edits of a `Splice`. FFmpeg moves the start of an edit to the next picture and everything else with it, but here
  times are those of the edit. `Decoding` (`thumbnail/decoded.rs`) decodes AV1, H.264, H.265 and VP9 from the last usable keyframe
  through the wanted packet. AV1 and VP9 keep hidden pictures and can restart at an unmarked keyframe.
  AV1 takes the best layer shown in that packet and VP9 the last picture shown, including a redisplay.
  For VP9 with `AlphaMode` 1, `thumbnail/alpha.rs` keeps the offsets of block additions in decoding order.
  It finds the mask's own restart, deducts the retained color picture from the decoder budget and reuses
  the decoded luma plane as full-range opacity. A missing or ambiguous mask cannot become an opaque picture.
  H.264 skips earlier pictures that no other depends on. For H.265, `hevc.rs` reads unit headers to find
  in-band parameter sets, explicit output flags and leading pictures suppressed at a broken link
  or the start of a sequence. Before cutting MP4, the planner reads these headers in decode order
  across fragments, resetting on a sample description change. Only sync samples with the required
  sets can start a copy. A Matroska copy with an empty `hev1` configuration needs the first retained
  slice to resolve its parameter sets in that sample.
  A seek restores earlier parameter sets from the current sample description before decoding the keyframe.
  H.265 marks the wanted packet and drains delayed pictures in presentation order. Each carries the display
  window and pixel shape in force when decoded.
  Motion JPEG only needs the wanted picture.
  `thumbnail/view.rs` has what the container says of size, shape, turn and colors, for which the stream is only
  asked where the container is silent.
  The file of an image has no tracks but a `Still` (`still.rs`), which is read whole when it is opened, and decoded only
  for a thumbnail (`thumbnail/still.rs`). `orientation.rs` finds in Exif which side is up. From there on, `Ready` in
  `thumbnail/shot.rs` is the same for a picture of a video and an image.
- `cli/` (`media-cli`) — the program `rmedia`, a thin layer over `media`. `rmedia inspect` prints a
  `Source`, or JSON from types of its own in `report.rs`. `cut`, `extract` and `remux` print a `Plan` and run
  it, `convert` runs a `Conversion` for sound or a video `Plan` with `H264` or `Av1`, and `thumbnail` a `Thumbnail`.
  `hls` publishes an `HlsPlan` as one directory, with `--mpeg-ts` for a single uncut AVC track.
  `dash` publishes a `DashPlan` with initialization and numbered segments for AVC, AAC-LC or both.
  Keep the original video forecast fields. The nested `audio` forecast has its own segment array
  and exact playback span. Check both with the same streaming comparison. Both delivery commands
  check the name before reading a pipe. DASH refuses damaged sources.
  HLS refuses to publish from a damaged pipe and can report damage on a named input.
  `files.rs` handles opening a source and making a new file, either of which can be a pipe.
  `rtp` sends one prepared MP2T plan, `AvcStream` (`--h264`), `AacStream` (`--aac`) or `OpusStream` (`--opus`)
  to one unicast listener over UDP. `Stream::mapping` supplies the same encoding, payload type
  and clock for live sends, the preview and SDP. H.264 uses dynamic type 96 and in-band
  parameter sets. AAC-hbr uses type 97, the codec sample rate and the full configuration
  in hex. Opus uses type 111, a 48 kHz clock and one packet per datagram. The CLI
  checks the largest packet and any permission to send trimmed audio before binding.
  The pure schedule
  in `cli/src/rtp/schedule.rs` drives nonblocking sends in `udp.rs`. The odd port carries
  RTCP sender reports and the final BYE. Preview opens no sockets. `--plan --sdp` writes
  a receiver description in place of the human summary, with CRLF line endings (RFC 8866).
  `rtsp` prepares one direct track with the same payload descriptions, packet limits
  and audio trim permission. `cli/src/rtp/serve.rs` prints the URL after binding,
  then accepts one interleaved TCP client. `serve/connection.rs` writes each reply or
  frame completely and handles control requests while waiting for the next deadline.
  `serve/clock.rs` excludes time before PLAY and during PAUSE. Only a complete RTP
  write confirms a prepared packet. Keep RTSP parsing and control in the protocol crate.
  `srt` prepares one H.264 transport stream before opening a connected UDP socket.
  `cli/src/srt/udp.rs` drives the cleartext caller, feedback, media deadlines and drain.
  Keep flow control, retransmission and packet parsing in the SRT crate. Preview never
  contacts a listener. Live commands are excluded from saved file and directory plans.
  For named paths, `--plan --json` in `document.rs` records the request and planned outcome,
  with a SHA-256 digest of every original byte from `Source::write_original`. `run` takes a saved
  request through the same parser in process. It checks the digest, outcome and warnings before
  publishing that plan. Its own `--plan` only verifies and prints.
  Its README documents every field, and a test holds the examples there to what is printed.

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
  element it is reading (WAV's keeps the head of a chunk and asks for the rest alone, and Ogg's asks for a header before its page), and works from any window
  that holds them. A fault that loses the place in
  the file is a final error. One that spoils a single value, track or block is reported, and
  reading goes on.
- **A writer refuses what it can't store exactly**, and says why. It never rounds a time or drops
  part of a block. Atoms that no longer hold and gaps that MP4 can't state are reported. A refusal writes nothing
  and leaves it usable. What it writes can be read even if the program stops before the end.
- **`media` says how it knows.** A length or frame rate is `Declared` by the file or `Counted` from its
  frames. `Source` keeps what the container stores beside the common description, and its fields are
  private so that the two can't drift apart. Damage becomes a `Note`; opening fails only if no track
  could be listed.
- **A cut is made where it was asked for.** The file does not start inside a picture: the picture is stored
  as starting there, because many players get the other wrong. It stays as it was only if another edit shows
  the part that would be lost. Matroska can't hide pictures, and browsers drop those that a file with fragments
  hides, so there a cut starts with the keyframe before, and the `Plan` says how much earlier that is. What a new
  file holds and does not show, and whatever it lacks, is in its `Plan`.
- **Parts that are missing in the source play nothing**, so that what comes after them still plays when it
  did.
- **What is decoded keeps its place.** There is silence for frames that are damaged or missing, and the
  `Conversion` says where. If nothing says how long they were, it is refused.
- **No file is ever replaced.** A new one appears under its name once it is complete, and only if the source
  is still the file that was opened.
- **A new file is worked out before its first byte is written**, and is written in order. So any `Plan` can go
  to a pipe, and nothing appears if planning fails. Only the checksum at the start of a FLAC file is put there last,
  and left out in a pipe.
- **Text from a file is untrusted.** `Display` escapes what could control a terminal and shortens the rest.
- MSRV is 1.100, as for `xml`.
- Codecs are written here from their specifications. Other decoders are used only to check them.
- Standards are pinned in the root `standards.toml`; their text is never committed.

## Testing

`types/tests/it/raw/*.txt` holds the timing fields of small test clips, printed by
`scripts/raw_dump.py`. Expected values come from the original MP4 or the source length, never from
the code under test.

`containers/*/tests/it` build their files byte by byte. Their drivers hand every file over whole, in
exactly the pieces asked for, and as a pipe (which WAV's does not read), and expect the same events from each. Matroska's `copy.rs`
walks the elements of written files with code of its own, not the crate's, and `index.rs` expects an `Index`
to make the same Clusters as a `Writer`. The headers that `wav` writes are compared with bytes put down by hand. Its `reading.rs`
has files of many GiB that are only a few bytes and a length. Those of `ogg` have pages with checksums taken bit by bit,
and `random.rs` spreads packets over pages at random and damages them: no packet may come back that never was in there.

`codecs/flac/tests/it` has the RFC's example files, clips that ffmpeg made, whose MD5 says what they have to
decode to, and frames that `build.rs` writes bit by bit with checksums of its own. `random.rs` is an encoder
that picks at random what a frame may hold. What the crate's `Encoder` makes is decoded again in `encoder.rs`.

`codecs/opus/tests/it` puts packets and headers down byte by byte, and compares what clips decode to with what libopus
made of them. What CELT makes up for empty frames only has to come close.

`codecs/h264/tests/it` puts units down number by number (`put.rs`), in the order of section 7.3 of the standard.
`clips.rs` compares the pictures of small streams with checksums of what FFmpeg decodes, and `hostile.rs` damages them.
`encoder.rs` decodes the samples the encoder makes. Its unit tests compare hidden and visible
pixels at all 52 quantizers. [Encoder checks and measurements](codecs/h264/README.md) use generated input.

`codecs/h265/tests/it` checks all two-byte NAL headers, truncations of configuration records, recovery at
known boundaries and round trips of escaped payloads. Hand-encoded intervals check dependent segments,
wavefront synchronization, PCM and memory limits. Four small ramps compare visible samples with HM.
The `units` and `slices` examples inspect Annex B streams. `decode` writes the visible planes in order.
`h265pictures.py` compares those bytes with PyAV or the high bit depth build of HM's TAppDecoder.

`codecs/av1/tests/it` also puts units down number by number, in the order of section 5 of the standard. `clips.rs` compares
what is read from random headers with a checksum of what the reader in `av1check.py` says, and `pictures.rs` compares
pictures with one of what dav1d decodes. The scripts find what differs. `decoder.rs` looks at which pictures come out, and when.

`codecs/vp9/tests/it` builds indexed packets, headers and tiles field by field. It checks that a failed frame
can be retried, and that a hidden frame can change size before a previous picture is shown again. `pictures.rs`
checks visible samples against libvpx through hidden references and redisplays. It checks how pictures and
motion are charged to the memory limit. The optional WebM test set stays outside the repository.

`codecs/png/tests/it` decodes images with the `png` crate and compares one of them byte by byte. For the decoder, `put.rs`
writes images of all kinds and knows what each pixel has to be. Their rows are not compressed, so where a file is cut
tells which of them are left.

`codecs/jpeg/tests/it` takes files apart by itself (`file.rs`) and compares each number with the formulas of the standard.
It also decodes images with the `zune-jpeg` crate, and compares one file byte by byte. For the decoder, `put.rs` writes files
of any shape with random numbers and codes, and what is decoded is compared with the equation of the standard.

`media/tests/it` opens the small clips in `media/tests/clips`, as they are and with a few bytes changed;
the README there says how they were made. Cuts are tested on files that `movie.rs` builds, whose samples hold
their own number. A plain player there says which one is on at a time, in the source and in the new file.
`in_fragments.rs` does the same for files with fragments, and checks what each fragment starts with.
`remux.rs` builds WebM files, and compares the blocks of a copy with those of its source. `ranges.rs` does so
for cuts of them, with blocks that hold their own number. `to_wav.rs` converts FLAC files that `flac_file.rs`
builds, whose samples count up, so that each one tells where it belongs. `tracks_to_wav.rs` puts such frames in
MP4 and Matroska files, and compares the sound with what a small model of the edit list says. `wav.rs` puts
WAV files down chunk by chunk, and compares the samples of new ones with theirs. `to_flac.rs` compares FLAC files with
WAV files made of the same sources. `to_opus.rs` checks sizes, page boundaries, pre-skip and final trim after reopening.
`ogg.rs` puts Ogg files down page by page. `opus_to_wav.rs` puts the clips of `media-opus` into MP4 and WebM files, and
compares what they are converted to with what libopus made of them. `ogg_to_wav.rs` does so with pages of Ogg, also when
some are missing or say the wrong time. `thumbnail.rs` makes pictures of H.264 that `stills.rs` writes bit by bit, each
block in a gray of its own, so that a test knows which picture it sees and which way up. Those that depend on others only
have one column of their own, so that it also knows which of them were decoded. It has the same blocks as JPEG images, too.
The AV1 and VP9 tests use packets with hidden and repeated pictures, false sync flags and several layers. They compare
thumbnails of WebM clips with those of the same packets in ordinary and fragmented MP4. The H.265 tests
check every thumbnail of an open GOP against independently decoded pixels and exercise a cut at its second
random access picture, where the following leading picture has to be skipped. They also cover a broken link,
a new sequence after EOS, Matroska header stripping and in-band replacements before the chosen keyframe.
`images.rs` makes JPEG and PNG files with Exif, color profiles and transparency of its own, whose corners tell which side is up.

Run: `cargo test -p media-types -p media-matroska -p media-isobmff -p media-wav -p media-ogg -p media-flac -p media-opus -p media-picture -p media-png -p media-jpeg -p media-h264 -p media-h265 -p media-av1 -p media-vp9 -p media -p media-cli`. To add a clip, or to check the dumps, the
reader and the writer on real files, with ffmpeg (NVENC), mkvmerge and mkvpropedit installed:

```sh
media/scripts/corpus.sh "$TMPDIR/clips"        # build the clips and their dumps
media/scripts/flaccheck.py "$TMPDIR/flac"      # what media-flac decodes must be what ffmpeg does, and the other way round
media/scripts/opuscheck.py "$TMPDIR/opus"      # what media-opus decodes must be what libopus does
cargo build --release -p media-opus --examples
uv run media/scripts/opusencode.py target/release/examples --all-rates --quality
media/scripts/pngcheck.py "$TMPDIR/png"        # ffmpeg must see the pixels that media-png was given
media/scripts/pngdecodecheck.py "$TMPDIR/pngd"    # what media-png decodes must be what libpng and ffmpeg do
media/scripts/jpegcheck.py "$TMPDIR/jpeg"      # files of media-jpeg must be as good as those of libjpeg, and as small
media/scripts/jpegdecodecheck.py "$TMPDIR/jpegd"   # what media-jpeg decodes must be what ffmpeg and libjpeg do, or one off
cargo run -p media-h265 --example units -- video.hevc
cargo run -p media-h265 --example slices -- video.hevc
cargo build --release -p media-h265 --example decode
uv run media/scripts/h265pictures.py target/release/examples/decode --first video.hevc
uv run media/scripts/h265pictures.py target/release/examples/decode --hm "$HM" --random 150
uv run media/scripts/h265pictures.py target/release/examples/decode --hm "$HM" --random 300 --inter
cargo build --release -p media-h264 --example encode --example decode
uv run media/scripts/h264encode.py target/release/examples --openh264 --quality
cargo build --release -p media-cli
uv run media/scripts/videocheck.py target/release --generate  # compare rmedia video with a direct encode of independently decoded samples
uv run media/scripts/videocheck.py target/release --generate --width 81  # 80-pixel H.264, native-depth area averages
uv run media/scripts/hlscheck.py target/release/rmedia --gstreamer  # local HTTP ranges in MP4 and TS, PyAV and GStreamer
uv run media/scripts/dashcheck.py target/release/rmedia --large --aac --gstreamer --seek-python /usr/bin/python3  # HTTP packets, segment starts, PCM, pictures and seeks
uv run --offline media/scripts/subtitlecheck.py target/release/rmedia  # Matroska from FFmpeg and MKVToolNix, cue times and text
uv run media/scripts/srtcheck.py target/release/rmedia --ipv6  # transport bytes, lost packets, final delivery and decoded pictures
uv run media/scripts/rtspcheck.py target/release/rmedia --gstreamer --ipv6  # interleaved players, packet times, audio bytes and decoded pictures
uv run media/scripts/rtpcheck.py target/release/rmedia --gstreamer --ipv6  # unicast loopback, transport bytes, RTCP and decoded video
uv run media/scripts/rtpcheck.py target/release/rmedia --h264 --gstreamer --ipv6  # individual NAL units, fragments and picture timing
uv run media/scripts/rtpcheck.py target/release/rmedia --aac --gstreamer --ipv6  # AAC-hbr framing, trims and both sampling rates
uv run media/scripts/rtpcheck.py target/release/rmedia --opus --gstreamer --ipv6  # packet bytes, 48 kHz timing, trims and decoded samples
uv run --offline media/scripts/tscheck.py target/release/rmedia    # TS programs, PID selection, elementary hashes and AVC exports against FFmpeg
uv run media/scripts/opusfile.py target/release/rmedia   # verify Ogg Opus packet timing and decoded audio
uv run media/scripts/soundcheck.py target/release/rmedia  # check copied audio packets, edits and decoded samples with H.264 video
media/scripts/h264check.py video.h264          # media-h264 must read the numbers that ffmpeg does
media/scripts/h264pictures.py --random 10000   # and decode streams that the script makes up to the samples that ffmpeg does
cargo build --release -p media-av1 --example headers --example av1_encode --example decode
uv run media/scripts/av1encode.py target/release/examples --aom --quality
uv run media/scripts/videocheck.py target/release --video av1 --generate --aom  # MP4, fragments, Matroska and WebM with dav1d and libaom
uv run media/scripts/videocheck.py target/release --video av1 --generate --aom --width 81  # odd width, including exact lossless samples
uv run media/scripts/soundcheck.py target/release/rmedia --video av1  # MP4 with copied audio
media/scripts/av1check.py target/release/examples/headers "$TMPDIR/av1" --random 3000    # media-av1 must read what ffmpeg does
media/scripts/av1pictures.py target/release/examples/decode "$TMPDIR/av1p" --random 3000    # and decode what dav1d does
media/scripts/av1argon.py target/release/examples/decode "$TMPDIR/argon.zip"   # optional AOMedia verification streams
cargo build --release -p media-vp9 --example headers
uv run --offline media/scripts/vp9check.py target/release/examples/headers --generate media/media/tests/clips/talk.webm
cargo build --release -p media-vp9 --examples
uv run --offline media/scripts/vp9pictures.py target/release/examples/decode --random 600
uv run --offline media/scripts/vp9pictures.py target/release/examples/decode --checksums target/release/examples/headers "$DIR"/vp9?-2-??-*.{webm,ivf}
media/scripts/wavcheck.py "$TMPDIR/wav"        # ffmpeg must read what media-wav wrote, and media-wav find what ffmpeg does
media/scripts/crosscheck.py "$TMPDIR/clips"    # ffprobe, dump, readers, copies and rmedia must agree
media/scripts/cutcheck.py "$TMPDIR/clips"      # what ffmpeg decodes of a cut must be what it does of the source
media/scripts/cutcheck_matroska.py "$TMPDIR/clips"    # the same for Matroska and WebM
media/scripts/convertcheck.py "$TMPDIR/convert"    # the same for WAV and FLAC files that rmedia converts FLAC, Opus and PCM to
media/scripts/thumbcheck.py target/release/rmedia    # thumbnails must be the pictures that FFmpeg decodes, turned and scaled
media/scripts/thumbcheck.py target/release/rmedia --av1    # with AV1, including film grain and 12-bit pictures
uv run --offline media/scripts/thumbcheck.py target/release/rmedia --hevc    # x265 open and closed GOPs in MP4, MOV and Matroska
uv run --offline media/scripts/thumbcheck.py target/release/rmedia --vp9    # VP9 from libvpx, including odd sizes, 4:4:0 and RGB
uv run --offline media/scripts/thumbcheck.py target/release/rmedia --vp9-alpha    # VP9 transparency with a separate mask stream
media/scripts/imagecheck.py target/release/rmedia "$TMPDIR/image"    # the same for images, against Pillow, LittleCMS and ImageMagick
```
