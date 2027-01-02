//! **media** — opens media files, says what is in them, and makes new ones from parts of them.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! let talk = media::open("talk.mp4")?;
//! for track in talk.tracks() {
//!     println!("{}: {}", track.index, track.kind);
//! }
//!
//! // Or all of it at once, for people to read.
//! print!("{talk}");
//! # let text = talk.to_string();
//! # let expected = "\
//! # talk.mp4  MP4  0:02.002  13.8 kB  55 kb/s
//! #   0  video  H.264  160x90, 29.97 fps    0:02.002
//! #   1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
//! # not read: udta at byte 13693
//! # ";
//! # assert_eq!(text, expected);
//! # Ok(())
//! # }
//! ```
//!
//! That prints:
//!
//! ```text
//! talk.mp4  MP4  0:02.002  13.8 kB  55 kb/s
//!   0  video  H.264  160x90, 29.97 fps    0:02.002
//!   1  audio  AAC    48000 Hz, 1 channel  0:02.000  eng
//! not read: udta at byte 13693
//! ```
//!
//! # Cut, split and remux
//!
//! Say what to take of a file, look at the [`Plan`] of the new one, and run it:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! # let folder = tempfile::tempdir()?;
//! # let clip = folder.path().join("clip.mp4");
//! use std::time::Duration;
//!
//! let talk = media::open("talk.mp4")?;
//! let part = talk.range(Duration::from_secs(1)..Duration::from_millis(1500));
//! let plan = part.plan(&clip)?;
//! println!("{plan}");
//! plan.run()?;
//! # assert_eq!(media::open(&clip)?.tracks(), plan.result().tracks());
//! # Ok(())
//! # }
//! ```
//!
//! Frames are copied and never coded anew. A new MP4 or `QuickTime` file starts and ends where it was asked to
//! all the same, not at a keyframe. A new Matroska or `WebM` file, or an MP4 one with fragments, has to start
//! with a keyframe, and the plan says how much earlier that is: see [`Source::range`]. What the new file holds
//! without showing it is in [`Plan::hidden`], and whatever else may surprise is in [`Plan::caveats`].
//! [`Source::only`] and [`Source::keep`] take some of the tracks, and [`Source::plan`] alone copies everything.
//!
//! The name of the new file says what it is to be. [`Source::plan_as`] takes a [`Container`] instead, which can
//! also ask for fragments, for players in web pages. Such a plan can also be written to anything else than a file:
//! see [`Plan::write`].
//!
//! For standalone subtitles, use [`Selection::subtitles_as`] on one Matroska
//! `S_TEXT/UTF8` track. For example, `source.keep([2]).subtitles_as(media::SubtitleFormat::WebVtt)?`
//! prepares track 2 for the web. A [`Selection::range`] clips overlapping cues
//! and rebases their timestamps. A [`SubtitlePlan`] gives exact byte and cue
//! counts before writing.
//!
//! To make an MPEG transport stream, select one complete H.264 `avc1` track from MP4,
//! fragmented MP4 or `QuickTime`. A movie with sound needs an explicit selection.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! # let folder = tempfile::tempdir()?;
//! # let path = folder.path().join("video.ts");
//! let movie = media::open("talk.mp4")?;
//! let plan = movie.only(media::Kind::Video).plan(&path)?;
//! println!("{plan}");
//! plan.run()?;
//! # assert_eq!(media::open(&path)?.format(), media::Format::MpegTs);
//! # Ok(()) }
//! ```
//!
//! [`Container::MpegTs`] writes one program with a video PID of 256. Planning reads all
//! selected pictures and stores the prepared transport in a temporary file. Allow disk
//! space for the full output, including for a dry run. The destination remains untouched.
//! The first decode time becomes 18000 ticks on a 90 kHz clock. The plan reports the
//! [shift and first presentation time](Caveat::TransportStart). Relative PTS and DTS
//! stay exact. The transport carries timestamps but no explicit final sample duration.
//!
//! Each sample must contain one progressive picture with square pixels. The first must be
//! an IDR. The writer inserts access unit delimiters where missing and repeats the stream
//! configuration before IDR pictures. It reads slice headers without decoding the image.
//! Export accepts single-view profiles from H.264 Annex A. It checks the profile and
//! level fields and reserved bits, plus picture and sequence constraints such as
//! bit depth and IDR-only coding. Full profile and level conformance, including
//! bitrate, decoder buffering and picture-timing SEI contents, remains unchecked.
//! Buffering periods must reference the picture's sequence and have in-band HRD settings.
//! The writer can move a standalone buffering period ahead of the x264 encoder identifier.
//! It checks message framing and sequence activation without simulating decoder buffers.
//! It refuses setup changes, gaps, trims, timestamp rounding, and frame intervals over 700 ms.
//!
//! Use [`Plan::send_mpeg_ts`] for timed groups of complete transport packets.
//! To deliver this same transport over RTP, call [`Plan::send_mp2t`] on the
//! unnamed plan. Each datagram comes with its deadline relative to the first
//! one. The caller controls waiting, the transport and successful sends.
//!
//! For a receiver expecting `H264/90000`, use [`Selection::prepare_h264`]
//! and [`AvcStream::send_h264`] to send the coded pictures directly.
//! The same picture and setup checks apply. There is no program clock,
//! so decode time starts at zero and intervals may exceed 700 ms.
//! Packets follow decoding order. Presentation timestamps may go backwards.
//! The first picture carries its parameter sets. The receiver needs the
//! negotiated payload type and `packetization-mode=1`.
//!
//! For MP4 audio, [`Selection::prepare_aac`] checks one AAC-LC track. Use
//! [`AacStream::audio_specific_config`] to signal its original setup and
//! [`AacStream::send_aac`] for one raw frame per AAC-hbr RTP packet.
//! Before opting into [`AacStream::include_trimmed`], check how many samples
//! are excluded by the edit list and final sample duration.
//!
//! For Ogg audio, [`Selection::prepare_opus`] checks a complete mono or stereo
//! Ogg Opus track. [`OpusStream::send_opus`] sends one original packet per
//! datagram, with a 48 kHz sample clock. RTP cannot tell a player to skip
//! samples at either end. Inspect the trim counts before explicitly allowing
//! those samples onto the wire with [`OpusStream::include_trimmed`].
//!
//! # Package for streaming
//!
//! [`Source::hls`] and [`Selection::hls`] produce an on-demand HLS playlist
//! with a single fragmented MP4 by default. Use [`Hls::mpeg_ts`] for an AVC
//! video in a transport stream. A [`HlsPlan`] exposes the text, each
//! segment's exact end time and byte range, and the underlying copy plan.
//! Serve both files together with byte-range support.
//!
//! For separate files per segment, select an H.264 video track, AAC-LC
//! audio track or both from MP4 and use [`Selection::dash`]. Its [`DashPlan`]
//! describes `index.mpd` and a [`DashTrack`] per selection, each with an
//! initialization file and numbered segments. Use [`DashPlan::run`] for a new
//! directory or [`DashPlan::write`] to supply storage for each file.
//!
//! # Convert
//!
//! Sound that is stored without loss can become a WAV file, which has the samples as they are, or a FLAC file, which
//! takes less space for the same ones. That is what FLAC files have, WAV files of whole numbers without compression,
//! and the FLAC and PCM tracks of all the others. Opus tracks can be converted too:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("../codecs/flac/tests/clips")?;
//! # let folder = tempfile::tempdir()?;
//! # let new = folder.path().join("talk.wav");
//! media::open("stereo24.flac")?.convert(&new)?.run()?;
//! # assert_eq!(std::fs::metadata(&new)?.len(), 68 + 1920 * 6);
//! # Ok(())
//! # }
//! ```
//!
//! For a smaller, lossy file, use `.opus` or `.ogg`. Both write Ogg Opus. The default is
//! 64 kbit/s for mono or 128 kbit/s for stereo at 48 kHz. To choose a bitrate and write
//! to a pipe, pass [`Container::OggOpus`] to [`Source::convert_as`]. The plan gives the
//! exact file size including both headers, every page and the final packet.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("../codecs/flac/tests/clips")?;
//! use media::Container;
//!
//! let source = media::open("stereo24.flac")?;
//! let plan = source.convert_as(Container::OggOpus { bitrate: Some(96_000) })?;
//! let mut bytes = Vec::new();
//! plan.write(&mut bytes)?;
//! assert_eq!(plan.size(), Some(bytes.len() as u64));
//! # assert_eq!(media::spool(&bytes[..])?.tracks(), [plan.track().clone()]);
//! # Ok(())
//! # }
//! ```
//!
//! Opus input is decoded to 16-bit samples. Saving them as FLAC cannot recover what was lost,
//! and encoding them as Opus again loses more. [`Source::keep`] chooses one audio track and
//! [`Source::range`] selects part of it. [`Source::convert`] describes how gaps are handled.
//!
//! A video track can become a video-only MP4 or Matroska file. This encodes the displayed pictures
//! in order, including a picture already on screen at the start of a cut. For example, to take the
//! first second of a video, limit its width to 128 pixels and make every tenth
//! picture independently decodable,
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! # let folder = tempfile::tempdir()?;
//! # let new = folder.path().join("first.mp4");
//! use std::time::Duration;
//! media::open("talk.webm")?.range(..Duration::from_secs(1))
//!     .h264().width(128).key_interval(10).plan(&new)?.run()?;
//! # let output = media::open(new)?;
//! # assert_eq!(output.tracks().len(), 1);
//! # let size = output.tracks()[0].setups[0].picture.unwrap();
//! # assert_eq!((size.width, size.height), (128, 72));
//! # Ok(())
//! # }
//! ```
//!
//! [`H264::width`] and [`Av1::width`] only shrink pictures. The H.264 encoder
//! needs even dimensions, so a width limit of 81 gives 80×46 from 160×90.
//! AV1 gives 81×46. Check the result in [`Plan::result`] before writing.
//!
//! Use [`Source::av1`] for AV1 video in MP4, Matroska or `WebM`. [`Av1::plan_as`] and
//! [`H264::plan_as`] describe the supported pictures and containers. Planning writes
//! encoded samples to temporary storage. To keep the selected sound in an MP4 file,
//! add [`Av1::copy_audio`] or [`H264::copy_audio`] before calling `plan` or `plan_as`.
//! [`Plan::write`] can then send the complete file to a pipe.
//!
//! # Thumbnails
//!
//! A PNG or JPEG file of one of the pictures of a video, in the size and colors that a web page or a file manager needs:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # std::env::set_current_dir("tests/clips")?;
//! # let folder = tempfile::tempdir()?;
//! # let cover = folder.path().join("cover.jpg");
//! media::open("talk.mp4")?.thumbnail().width(120).plan(&cover)?.run()?;
//! # assert!(std::fs::read(&cover)?.starts_with(b"\xFF\xD8"));
//! # Ok(())
//! # }
//! ```
//!
//! [`Source::thumbnail`] says which picture that is, and how to ask for another.
//!
//! A JPEG, PNG, AVIF or HEIC still can be the source as well. The new image is then upright, as the camera noted in the old one, and
//! has the colors that its color profile means. Nothing else that is noted in the old one, such as where a photo was
//! taken, gets into the new one.
//!
//! # Three levels of detail
//!
//! - [`Source`] and its [`Track`]s describe every container in the same terms. Where a file claims
//!   something that was not checked, such as how long it lasts, the type says so: see [`Length`]
//!   and [`FrameRate`]. The file of an image has no tracks: it is a [`Still`], in [`Source::images`].
//! - [`Source::notes`] and [`Source::coverage`] say what is damaged, what was not read, and how far
//!   reading got. A damaged file still opens if its tracks can be listed.
//! - [`Source::stored`] has everything as the container stores it: edit lists, codec setup, where each
//!   thing is in the file, and, for MP4, the packets.
//!
//! # Limits
//!
//! - What comes through a pipe is stored in full before it is read: see [`spool`].
//! - Remuxing between MP4, Matroska and `WebM` is supported except from Matroska to `WebM`.
//!   To encode a Matroska video as `WebM`, use [`Source::av1`]. A `QuickTime` file can become
//!   Matroska. Only `QuickTime` input can produce `QuickTime` output. Only MP4 output can have fragments.
//! - FLAC, Opus and integer PCM can become WAV, FLAC or Ogg Opus. Opus output accepts mono and
//!   left/right stereo from 8 to 384 kHz, resampling to 48 kHz when needed.
//!   There is no AAC or floating-point PCM conversion yet.
//!   Original names, languages and other metadata are left behind.
//! - In an MPEG transport stream, [inspect the programs](MpegTs) or
//!   [extract one elementary stream](Source::elementary). Opening
//!   stops at the first complete set of maps with a stream or after 16 MiB. Times and frame properties
//!   are unknown. Only aligned 188-byte packets are recognized.
//! - Only Opus can be converted from Ogg. Duration is known for Opus, and for Vorbis and FLAC
//!   that were not cut out of something longer, unless a stream ends
//!   more than 128 KiB before the file does. If others were joined to it, only the first is described and converted.
//! - A FLAC file can only be converted. It has to start with `fLaC`, or an ID3 tag before that, and frames that are
//!   out of order are refused. So are files that were joined without numbering their frames anew.
//! - Opening a Matroska or `WebM` file reads up to its first frame and no further. So the lengths and
//!   frame rates are those the file declares, and tags after the frames are not seen.
//! - A WAV file can only be converted, and only if its samples are whole numbers without compression. How long
//!   compressed sound in one lasts is not known. Titles and marks in it are named in [`Source::notes`] and not read.
//! - Video thumbnails work with AV1, H.264, H.265 and VP9, and with Motion JPEG if each
//!   picture has one image. H.265 needs a single layer of complete frames. AV1 tile lists are unsupported.
//!   For VP9 transparency in Matroska or `WebM`, the track must declare `AlphaMode` 1 and carry one VP9 mask
//!   per block, with one frame per block.
//! - JPEG, PNG, AVIF and HEIC stills are read whole, so they can't have
//!   more than 256 MiB. For a thumbnail, the picture may take 1 GiB if it is PNG, which is enough for 268 million pixels
//!   with 8 bits and transparency, and a third of that if it is JPEG. Nor can a JPEG file be opened if `media-jpeg` can't decode its kind, such as one with four colors for print.
//! - AVIF stills need one coded primary image in one local extent. Rotation and CICP color are supported.
//!   AVIF grid, alpha, layered and sequence layouts, mirroring, clean aperture and ICC profiles are unsupported.
//! - HEIC stills with a `heic` or `heix` brand need one independently coded `hvc1` primary image in one local extent,
//!   with one VPS, SPS and PPS in `hvcC`. The native HEVC decoder applies the conformance window before rotation.
//!   SDR and HDR CICP color work as with AVIF. The same layout, transformation and profile exclusions apply.
//! - PNG thumbnails preserve PQ and HLG in 16 bits with the source primaries. JPEG thumbnails require SDR.
//! - If an image or video is transparent in places, so is a PNG thumbnail of it. A JPEG one has white behind it, and no other color
//!   can be chosen.
//! - Only the first image of a JPEG file is used, not a preview or a map of its brightest parts that comes after it, and
//!   of an animated PNG file only the image that programs without animations show. Pixels are taken to be square.
//! - Color profiles are only known if they mean the colors of a common standard, such as sRGB or Display P3. A thumbnail of an image with
//!   another one has a caveat. The older `gAMA` and `cHRM` of PNG files are ignored without
//!   one. That an image is damaged is only found when a thumbnail of it is made.
//! - Titles and other metadata of MP4 files are not read.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod av1;
mod avif;
mod codec;
mod codec_string;
mod coding;
mod container;
mod conversion;
mod delivery;
mod error;
mod exact;
mod flac;
mod heic;
mod hevc;
mod image_item;
mod input;
mod language;
mod look;
mod matroska;
mod mp4;
mod mpegts;
mod new_file;
mod note;
mod ogg;
mod orientation;
mod origin;
mod output;
mod plan;
mod remux;
mod scan;
mod selection;
mod show;
mod source;
mod splice;
mod still;
mod subtitle;
mod survey;
mod thumbnail;
mod track;
mod video;
mod wav;

pub use codec::Codec;
pub use container::Container;
pub use conversion::Conversion;
pub use delivery::{Dash, DashPlan, DashTrack, Hls, HlsPlan};
pub use error::{Action, Error, ErrorKind, Refusal};
pub use flac::Flac;
pub use hls;
pub use matroska::Matroska;
pub use media_av1;
pub use media_flac;
pub use media_h264;
pub use media_isobmff;
pub use media_jpeg;
pub use media_matroska;
pub use media_mpegts;
pub use media_ogg;
pub use media_opus;
pub use media_picture;
pub use media_png;
pub use media_types;
pub use media_vp9;
pub use media_wav;
pub use mp4::Mp4;
pub use mpegts::{ElementaryPlan, MpegTs, MpegTsFault};
pub use note::{Coverage, Fault, Note};
pub use ogg::{Ogg, OggFault, OggStream, OpusStream};
pub use plan::{Caveat, Hidden, Plan};
pub use remux::{AacStream, AvcStream};
pub use rtp;
pub use selection::Selection;
pub use show::Plain;
pub use source::{Format, Source, Stored, open, spool, spool_in};
pub use still::Still;
pub use subtitle::{SubtitleFault, SubtitleFormat, SubtitlePlan};
pub use thumbnail::{Image, Shot, Shown, Thumbnail};
pub use track::{FrameRate, Kind, Length, Moment, Picture, Setup, Sound, Track};
pub use video::{Av1, H264};
pub use wav::Wav;
