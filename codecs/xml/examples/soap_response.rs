//! Inspect a complete SOAP response without defining a type for each operation.
use std::io::{self, Write};
use xml::Document;

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let wire = br#"<Envelope xmlns="http://www.w3.org/2003/05/soap-envelope">
        <Body><d:GetDeviceInformationResponse xmlns:d="http://www.onvif.org/ver10/device/wsdl">
            <d:Manufacturer>A &amp; B</d:Manufacturer><d:Model>Outdoor</d:Model>
            <d:FirmwareVersion>1.2</d:FirmwareVersion><d:SerialNumber>0007</d:SerialNumber>
            <d:HardwareId>rev2</d:HardwareId>
        </d:GetDeviceInformationResponse></Body>
    </Envelope>"#;
    let doc = Document::parse(wire)?;
    let envelope = doc.root();
    if envelope.name() != (SOAP, "Envelope").into() {
        return Err("expected SOAP 1.2 envelope".into());
    }
    let body = envelope.child((SOAP, "Body"))?;
    let info = body.child((DEVICE, "GetDeviceInformationResponse"))?;
    let mut output = io::stdout().lock();
    for field in ["Manufacturer", "Model", "SerialNumber"] {
        writeln!(output, "{field} = {}", info.child((DEVICE, field))?.text()?)?;
    }
    Ok(())
}
