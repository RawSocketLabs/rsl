//! Prints what the slices of a raw H.264 stream say, and their parameter sets whenever other ones are used:
//!
//! ```console
//! $ cargo run -p media-h264 --example headers -- video.h264
//! ```
//!
//! ffmpeg makes such a stream from an MP4 or Matroska file: `ffmpeg -i video.mp4 -c:v copy video.h264`.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::sync::Arc;

use media_h264::{Kind, Sets, Slice, Units};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: headers <FILE>")?;
    let stream = fs::read(path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let mut sets = Sets::new();
    let mut last: Option<Slice> = None;
    for unit in Units::after_start_codes(&stream)? {
        let unit = unit?;
        if !matches!(unit.kind, Kind::Slice | Kind::IdrSlice | Kind::Partition) {
            if let Err(error) = sets.add(&unit) {
                writeln!(out, "{:?}: {error}", unit.kind)?;
            }
            continue;
        }
        let slice = match sets.slice(&unit) {
            Ok(slice) => slice,
            Err(error) => {
                writeln!(out, "Error: {error}")?;
                continue;
            }
        };
        print(&slice, last.as_ref(), &mut out)?;
        last = Some(slice);
    }
    out.flush()?;
    Ok(())
}

/// Prints a slice, and the parameter sets if they are others than those of the `last` one.
fn print(slice: &Slice, last: Option<&Slice>, out: &mut impl Write) -> io::Result<()> {
    let (sequence, picture) = (&slice.sequence, &slice.picture);
    if last.is_none_or(|last| !Arc::ptr_eq(&last.sequence, sequence)) {
        writeln!(out, "{sequence:?}")?;
        writeln!(out, "{:?}", sequence.format())?;
    }
    if last.is_none_or(|last| !Arc::ptr_eq(&last.picture, picture)) {
        writeln!(out, "{picture:?}")?;
    }
    let is_first = last.is_none_or(|last| slice.starts_picture(last));
    write!(out, "Slice {{ starts_picture: {is_first}")?;
    write!(out, ", first: {}, kind: {:?}", slice.first, slice.kind)?;
    write!(out, ", importance: {}", slice.importance)?;
    write!(out, ", plane: {}", slice.plane)?;
    write!(out, ", frame_num: {}", slice.frame_num)?;
    write!(out, ", structure: {:?}", slice.structure)?;
    write!(out, ", idr: {:?}, place: {:?}", slice.idr, slice.place)?;
    write!(out, ", redundant: {}", slice.redundant)?;
    write!(out, ", is_direct_spatial: {}", slice.is_direct_spatial)?;
    write!(out, ", lists: {:?}", slice.lists)?;
    write!(out, ", weight_shifts: {:?}", slice.weight_shifts)?;
    write!(out, ", marking: {:?}", slice.marking)?;
    write!(out, ", cabac_table: {:?}", slice.cabac_table)?;
    write!(out, ", quantizer: {}", slice.quantizer)?;
    writeln!(out, ", deblocking: {:?} }}", slice.deblocking)
}
