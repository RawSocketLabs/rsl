//! Lists VP9 frames, including those hidden inside packets of an IVF file.
//!
//! ```console
//! $ ffmpeg -i clip.webm -map 0:v:0 -c copy -copyinkf clip.ivf
//! $ cargo run -p media-vp9 --example headers -- clip.ivf
//! ```

mod ivf;

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write, stdout};

use media_vp9::{FrameKind, Frames, Header, Headers};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err("usage: headers <INPUT.ivf>".into());
    };
    let mut output = BufWriter::new(stdout().lock());
    let mut headers = Headers::new();
    let mut packet = 0;
    ivf::read(BufReader::new(File::open(path)?), |bytes| {
        for frame in Frames::new(bytes)? {
            let header = headers.read(frame)?;
            let image = header.image();
            let format = image.format;
            write!(
                output,
                "packet={packet} profile={} size={}x{} render={}x{} bits={} layout={:?} color={} shown={} ",
                image.profile,
                format.width,
                format.height,
                image.render_width,
                image.render_height,
                format.luma_bits,
                format.layout,
                image.color_space,
                u8::from(header.is_shown())
            )?;
            match header {
                Header::Again { slot, .. } => writeln!(output, "again={slot}")?,
                Header::New(frame) => {
                    let (columns, rows) = frame.tiles.dimensions();
                    let coding = frame.coding()?;
                    writeln!(
                        output,
                        "key={} resilient={} refresh={} context={} save={} adaptive={} filter={} sharp={} quantizer={} segments={} tiles={columns}x{rows} compressed={} transforms={:?} references={:?}",
                        u8::from(frame.kind == FrameKind::Key),
                        u8::from(frame.is_error_resilient),
                        frame.refreshes,
                        frame.selected,
                        u8::from(frame.saves_context),
                        u8::from(frame.is_adaptive),
                        frame.filter.level,
                        frame.filter.sharpness,
                        frame.quantizer.base,
                        u8::from(frame.segmentation.is_enabled),
                        frame.compressed.len(),
                        coding.transforms,
                        coding.references
                    )?;
                }
                _ => return Err("unknown VP9 header".into()),
            }
        }
        packet += 1;
        Ok(true)
    })?;
    output.flush()?;
    Ok(())
}
