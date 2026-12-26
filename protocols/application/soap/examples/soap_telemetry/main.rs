//! A driver commits exactly once for a matching, validated telemetry report.
//! Run with `cargo run -p soap --example soap_telemetry`.
mod model;

use model::{Report, receive};
use soap::{Error, Fault, FaultCode, Reply};

fn deliver(
    wire: &[u8],
    request_id: &str,
    next_sequence: u64,
    store: &mut Vec<Report>,
) -> Result<Option<Fault>, Error> {
    match receive(wire, request_id)? {
        Reply::Success(report) => {
            if report.sequence != next_sequence {
                return Err(Error::Response("unexpected sequence"));
            }

            // Replace this with a single transaction in a persistent store.
            store.push(report);
            Ok(None)
        }
        Reply::Fault(fault) => Ok(Some(fault)),
    }
}

fn main() -> Result<(), Error> {
    let wire = include_bytes!("../data/report.xml");
    let mut store = Vec::new();
    assert!(deliver(wire, "report-42", 42, &mut store)?.is_none());
    let rows = &store[0].readings;
    assert_eq!(rows.len(), 3);
    assert_eq!(
        (rows[0].sensor.as_str(), rows[0].temperature),
        ("roof & east", -3250)
    );
    assert_eq!(rows[1].sensor, "乾燥室");

    // A delayed response to the previous request cannot be committed again.
    assert_eq!(
        deliver(wire, "report-43", 43, &mut store),
        Err(Error::Header("expected one matching ID"))
    );

    let remote = include_bytes!("../data/fault.xml");
    let fault = deliver(remote, "report-42", 42, &mut store)?.expect("fixture returns a fault");
    assert_eq!(fault.code, FaultCode::Sender);
    assert_eq!(
        fault.subcodes[0].name(),
        xml::Name::new(model::SERVICE, "UnknownSensor")
    );
    assert_eq!(store.len(), 1);
    Ok(())
}
