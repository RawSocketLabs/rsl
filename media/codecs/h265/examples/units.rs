//! Lists the byte position, stored and unescaped sizes and header of each HEVC unit.
//!
//! ```console
//! $ cargo run -p media-h265 --example units -- video.hevc
//! ```

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write};

use media_h265::Units;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err("usage: units <FILE.hevc>".into());
    };
    let bytes = fs::read(path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    for unit in Units::after_start_codes(&bytes)? {
        let unit = unit?;
        let at = unit.bytes.as_ptr().addr() - bytes.as_ptr().addr();
        writeln!(
            out,
            "at={at} bytes={} rbsp={} layer={} temporal={} kind={:?}",
            unit.bytes.len(),
            unit.payload()?.len(),
            unit.layer,
            unit.temporal,
            unit.kind,
        )?;
    }
    out.flush()?;
    Ok(())
}
