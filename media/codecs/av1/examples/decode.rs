//! Decodes a stream of units and writes the samples of its pictures, one plane after the other, as
//! `ffmpeg -f rawvideo` does.
//!
//! ```console
//! $ cargo run --release -p media-av1 --example decode -- clip.obu clip.yuv
//! $ cargo run --release -p media-av1 --example decode -- --annex-b --all-layers scalable.obu layers.yuv
//! ```
//!
//! Use `--annex-b` for length-delimited streams and `--all-layers` to include every spatial layer
//! in operating point zero. Without either, the input is low-overhead and the output is the best layer.
//! `--memory BYTES` raises or lowers the 1 GiB limit for decoded pictures and working space.
//! Give `-` as the output to send just the raw samples to standard output. This works even for
//! streams whose decoded pictures would take more space than is available on disk.
//! `--argon-tiles` reads Argon's Annex B tile streams and writes the planes of each listed tile.
//! Half the memory budget is for anchors and half for the decoder in that mode.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write, stderr, stdout};
use std::path::Path;
use std::sync::Arc;

use media_av1::{Decoder, Kind, Shown, Units};
use media_picture::Picture;
use tempfile::NamedTempFile;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args_os().skip(1).peekable();
    let mut annex_b = false;
    let mut all_layers = false;
    let mut argon_tiles = false;
    let mut most = 1 << 30;
    loop {
        if arguments.next_if(|arg| arg == "--annex-b").is_some() {
            annex_b = true;
        } else if arguments.next_if(|arg| arg == "--all-layers").is_some() {
            all_layers = true;
        } else if arguments.next_if(|arg| arg == "--argon-tiles").is_some() {
            argon_tiles = true;
        } else if arguments.next_if(|arg| arg == "--memory").is_some() {
            let bytes = arguments.next().ok_or("give a number of bytes")?;
            most = bytes.to_str().ok_or("not a number of bytes")?.parse()?;
        } else {
            break;
        }
    }
    let (Some(from), Some(to), None) = (arguments.next(), arguments.next(), arguments.next())
    else {
        return Err(
            "usage: decode [--annex-b] [--all-layers] [--argon-tiles] [--memory BYTES] <STREAM> <OUTPUT>".into(),
        );
    };
    let stream = fs::read(from)?;
    let run = |file: &mut dyn Write| {
        if argon_tiles {
            return tiles(&stream, most, file);
        }
        let mut decoder = Decoder::new(most);
        if all_layers {
            decoder = decoder.all_layers();
        }
        if annex_b {
            decode(&mut decoder, Units::annex_b(&stream), file)
        } else {
            decode(&mut decoder, Units::new(&stream), file)
        }
    };
    if to == "-" {
        run(&mut BufWriter::new(stdout().lock()))?;
        return Ok(());
    }
    let to = Path::new(&to);
    let folder = to.parent().filter(|path| !path.as_os_str().is_empty());
    let output = NamedTempFile::new_in(folder.unwrap_or(Path::new(".")))?;
    let mut file = BufWriter::new(output);
    let count = run(&mut file)?;
    file.into_inner()?.persist_noclobber(to)?;
    let what = if argon_tiles { "tiles" } else { "pictures" };
    writeln!(stdout(), "{count} {what}")?;
    Ok(())
}

fn decode<'a>(
    decoder: &mut Decoder,
    units: impl Iterator<Item = Result<media_av1::Unit<'a>, media_av1::Error>>,
    file: &mut dyn Write,
) -> Result<usize, Box<dyn Error>> {
    let mut refused = BTreeMap::new();
    let mut count = 0;
    for unit in units {
        if let Err(error) = decoder.push(&unit?, None) {
            *refused.entry(error.to_string()).or_insert(0) += 1;
        }
        while let Some(shown) = decoder.next_picture() {
            write(file, &shown, count)?;
            count += 1;
        }
    }
    decoder.finish();
    while let Some(shown) = decoder.next_picture() {
        write(file, &shown, count)?;
        count += 1;
    }
    for (error, units) in refused {
        writeln!(stderr(), "{units} units refused: {error}")?;
    }
    file.flush()?;
    Ok(count)
}

/// The three count bytes of Argon metadata type 30, followed by AV1 trailing bits.
fn tile_counts(body: &[u8]) -> Result<(usize, usize), &'static str> {
    let &[count @ 1..=128, high, low, 0x80, ref padding @ ..] = body else {
        return Err("invalid tile metadata");
    };
    if padding.iter().any(|&byte| byte != 0) {
        return Err("invalid tile metadata padding");
    }
    Ok((
        usize::from(count),
        usize::from(u16::from_be_bytes([high, low])),
    ))
}

/// Argon sections 9.3 to 9.6. Its application-specific metadata supplies the counts.
/// The reference checksum covers only the tiles, each in plane order, with no empty cells.
fn tiles(stream: &[u8], most: u64, file: &mut dyn Write) -> Result<usize, Box<dyn Error>> {
    let mut decoder = Decoder::new(most / 2).all_layers();
    let mut left = most - most / 2;
    let mut units = Units::annex_b(stream);
    for kind in [Kind::Delimiter, Kind::Sequence] {
        let unit = units.next().ok_or("missing sequence header")??;
        if unit.kind != kind {
            return Err("expected a delimiter and sequence header".into());
        }
        decoder.push(&unit, None)?;
    }

    // Section 9.3.2 puts the only count record immediately after the initial sequence header.
    let metadata = units.next().ok_or("missing tile metadata")??;
    let Some((30, body)) = metadata.metadata()? else {
        return Err("missing tile metadata".into());
    };
    let (required, expected) = tile_counts(body)?;
    let mut units = units.map(|unit| {
        let unit = unit?;
        if let Some((30, _)) = unit.metadata()? {
            return Err(media_av1::Error::Value("duplicate tile metadata"));
        }
        Ok(unit)
    });
    let mut anchors = Vec::with_capacity(required);
    let header = loop {
        let unit = units.next().ok_or("missing camera header")??;
        if unit.kind == Kind::FrameHeader && anchors.len() == required {
            break unit;
        }
        decoder.push(&unit, None)?;
        while let Some(shown) = decoder.next_picture() {
            if shown.is_damaged || anchors.len() == required {
                return Err("invalid anchor picture".into());
            }
            left = left
                .checked_sub(extra(&anchors, &shown.picture))
                .ok_or("anchors exceed the memory limit")?;
            anchors.push(shown.picture);
        }
    };

    let mut headers = decoder.headers().clone();
    let sequence = headers.sequence().cloned();
    let mut camera = decoder.camera(&header)?;
    let mut lists = 0;
    let mut count = 0;
    for unit in units {
        let unit = unit?;
        match unit.kind {
            Kind::TileList => {
                if let Some(list) = camera.list(&unit)? {
                    lists += 1;
                    if lists > expected {
                        return Err("too many tile lists".into());
                    }
                    for entry in list {
                        samples(file, &camera.decode(&entry, &anchors)?)?;
                        count += 1;
                    }
                }
            }
            Kind::Sequence => {
                // Some lists repeat the sequence with different padding.
                headers.read(&unit)?;
                if headers.sequence() != sequence.as_ref() {
                    return Err("new sequence after the camera header".into());
                }
            }
            Kind::Delimiter | Kind::Padding | Kind::Metadata | Kind::Other(_) => {}
            _ => return Err("unexpected unit after the camera header".into()),
        }
    }
    if lists != expected || lists == 0 {
        return Err("wrong number of tile lists".into());
    }
    file.flush()?;
    Ok(count)
}

/// An anchor can be an earlier frame shown again, with no new storage.
fn extra(anchors: &[Picture], next: &Picture) -> u64 {
    if anchors.iter().any(|earlier| match (earlier, next) {
        (Picture::Eight(a), Picture::Eight(b)) => Arc::ptr_eq(a, b),
        (Picture::Sixteen(a), Picture::Sixteen(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }) {
        return 0;
    }
    let planes = 0..next.format().layout.planes();
    match next {
        Picture::Eight(frame) => planes.map(|p| frame.stored(p).samples().len() as u64).sum(),
        Picture::Sixteen(frame) => planes
            .map(|p| 2 * frame.stored(p).samples().len() as u64)
            .sum(),
    }
}

fn write(file: &mut dyn Write, shown: &Shown, index: usize) -> io::Result<()> {
    if shown.is_damaged {
        writeln!(stderr(), "picture {index} is damaged")?;
    }
    samples(file, &shown.picture)
}

fn samples(file: &mut dyn Write, picture: &Picture) -> io::Result<()> {
    match picture {
        Picture::Eight(frame) => {
            for plane in 0..frame.format().layout.planes() {
                for row in frame.plane(plane).rows() {
                    file.write_all(row)?;
                }
            }
        }
        Picture::Sixteen(frame) => {
            let mut bytes = Vec::new();
            for plane in 0..frame.format().layout.planes() {
                for row in frame.plane(plane).rows() {
                    bytes.clear();
                    bytes.extend(row.iter().flat_map(|sample| sample.to_le_bytes()));
                    file.write_all(&bytes)?;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn tile_counts_require_the_stop_bit_and_zero_padding() {
    assert_eq!(tile_counts(&[1, 0, 1, 0x80]), Ok((1, 1)));
    assert_eq!(tile_counts(&[128, 1, 2, 0x80, 0, 0]), Ok((128, 258)));
    assert!(tile_counts(&[1, 0, 1]).is_err());
    assert!(tile_counts(&[1, 0, 1, 0]).is_err());
    assert!(tile_counts(&[1, 0, 1, 0x80, 1]).is_err());
    assert!(tile_counts(&[129, 0, 1, 0x80]).is_err());
}
