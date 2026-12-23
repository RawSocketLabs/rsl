//! Process two concatenated XML frames in small chunks, then archive the original report.
//! HTTP message framing and SOAP protocol checks belong to the surrounding application.
mod telemetry;
use std::io::{self, Read, Write};
use telemetry::{Envelope, FAULT, REPORT, Reading, Reply, SERVICE, SOAP};
use xml::{Decoder, Encoder, ExtensionPolicy, Fidelity, Limits, Name};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let decoder = Decoder::builder()
        .limits(Limits {
            bytes: 65536,
            depth: 16,
            ..Limits::default()
        })
        .build()?;
    let mut stream = decoder.stream();
    let mut output = io::stdout().lock();
    let mut received = 0;
    let frames = [REPORT, FAULT].concat();
    let mut input = frames.as_slice();
    loop {
        let mut buffer = stream.receive_buffer(37)?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        buffer.commit(n)?;
        while let Some(envelope) = stream.next_owned::<Envelope>()? {
            received += 1;
            match &envelope.body {
                Reply::Report { sequence, reading } => {
                    writeln!(output, "Report {sequence}")?;
                    for item in reading {
                        match item {
                            Reading::Temperature {
                                sensor,
                                milli_celsius,
                                ..
                            } => writeln!(output, "  {sensor} = {milli_celsius} m°C")?,
                            Reading::Spectrum {
                                sensor,
                                bins,
                                samples,
                            } => {
                                writeln!(output, "  {sensor} = {bins:?}, {} bytes", samples.len())?;
                            }
                            Reading::Vendor(name) => {
                                writeln!(output, "  Unhandled type {:?}", name.name())?;
                            }
                        }
                    }
                }
                Reply::Fault { code, reason } => {
                    assert_eq!(code.value.name(), Name::new(SOAP, "Sender"));
                    for text in &reason.text {
                        writeln!(output, "{} — {}", text.lang, text.message)?;
                    }
                    let wire = Encoder::new()
                        .root_prefix(SOAP, "env")?
                        .root_prefix(SERVICE, "t")?
                        .to_vec(&envelope)?;
                    assert_eq!(Envelope::decode_exact(&wire)?, envelope);
                }
            }
        }
    }
    stream.finish()?;
    assert_eq!(received, 2);

    // Capture from the original frame while its source bytes are still available.
    let archive = Envelope::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Exact)
        .capture_exact(REPORT)?;
    writeln!(output, "{} extensions archived", archive.extensions().len())?;
    assert_eq!(archive.as_bytes()?, REPORT);
    Ok(())
}
