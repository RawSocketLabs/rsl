//! Prints the type, quantizer, coded position and stored data offset of each slice segment.
//!
//! ```console
//! $ cargo run -p media-h265 --example slices -- video.hevc
//! ```

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write};

use media_h265::{Kind, Sets, Units};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err("usage: slices <FILE.hevc>".into());
    };
    let bytes = fs::read(path)?;
    let mut sets = Sets::new();
    let mut out = BufWriter::new(io::stdout().lock());
    for unit in Units::after_start_codes(&bytes)? {
        let unit = unit?;
        if !matches!(unit.kind, Kind::Slice(_)) {
            sets.add(&unit)?;
            continue;
        }
        let segment = sets.slice(&unit)?;
        let at = unit.bytes.as_ptr().addr() - bytes.as_ptr().addr();
        let grid = &segment.sets.grid;
        let data = at + segment.entries()[0].stored;
        write!(
            out,
            "at={at} data={data} pps={} ctb=({}, {}) subsets={}",
            segment.sets.picture.id,
            segment.address % grid.width(),
            segment.address / grid.width(),
            segment.entries().len()
        )?;
        if let Some(slice) = segment.slice {
            writeln!(
                out,
                " kind={:?} poc_lsb={} qp={} output={}",
                slice.kind, slice.poc_lsb, slice.qp, slice.output
            )?;
        } else {
            writeln!(out, " dependent")?;
        }
    }
    out.flush()?;
    Ok(())
}
