//! Write the bytes that the signature of a program has to cover to standard
//! output, for `openssl` or a signing service.
//!
//! ```console
//! cargo run -p rsl-ebpf --features loader --example sign -- app.o entry > entry.bytes
//! ```

use std::error::Error;
use std::io::{self, Write};
use std::{env, fs};

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let (Some(object), Some(program), None) = (args.next(), args.next(), args.next()) else {
        return Err("expected an object file and the name of a program".into());
    };
    let object = fs::read(object)?;
    let plan = Image::parse(&object)?.bind(&Globals::default())?;
    io::stdout().write_all(&plan.signing_bytes(&program)?)?;
    Ok(())
}
