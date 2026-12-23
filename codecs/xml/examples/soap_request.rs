//! Encode two different operations with the same SOAP 1.2 body mapping.
//! This example covers XML only. A SOAP endpoint also needs protocol validation.
use std::io::{self, Write};
use xml::{Case, Encoder, xml};

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";

#[xml(from, ns=SOAP, rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
struct Envelope<T> {
    #[xml(wrapped)]
    body: T,
}

#[xml(ns=DEVICE, rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
enum Operation {
    GetDeviceInformation,
    SetHostname { name: String },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let encoder = Encoder::new()
        .root_prefix(SOAP, "s")?
        .root_prefix(DEVICE, "tds")?;
    let mut output = io::stdout().lock();
    for command in [
        Operation::GetDeviceInformation,
        Operation::SetHostname {
            name: "camera-01".into(),
        },
    ] {
        let request: Envelope<_> = command.into();
        let wire = encoder.to_vec(&request)?;
        assert_eq!(Envelope::<Operation>::decode_exact(&wire)?, request);
        writeln!(output, "{}", std::str::from_utf8(&wire)?)?;
    }
    Ok(())
}
