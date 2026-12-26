//! Wire models and service rules shared by the example and its regression cases.
use soap::{Error, Header, Receiver, Reply};
use xml::{ExtensionPolicy, xml};

pub(super) const SERVICE: &str = "urn:example:telemetry:v1";

/// A complete batch. The service includes a count so lost records are detectable.
#[xml(read_only, ns = SERVICE, extensions = ExtensionPolicy::Deny, validate = Self::check)]
#[derive(Debug, PartialEq)]
pub(super) struct Report {
    /// Monotonic sequence number assigned by this service.
    #[xml(attribute)]
    pub(super) sequence: u64,

    /// Claimed number of readings.
    #[xml(attribute)]
    count: usize,

    /// Individual measurements in wire order.
    #[xml(element)]
    pub(super) readings: Vec<Reading>,
}

impl Report {
    fn check(&self) -> Result<(), &'static str> {
        if self.count != self.readings.len() {
            return Err("wrong record count");
        }
        if self.readings.iter().any(|row| row.sensor.trim().is_empty()) {
            return Err("missing sensor name");
        }
        Ok(())
    }
}

/// Temperature from one sensor.
#[xml(read_only, ns = SERVICE, extensions = ExtensionPolicy::Deny)]
#[derive(Debug, PartialEq)]
pub(super) struct Reading {
    /// Decoded sensor identifier.
    #[xml(attribute)]
    pub(super) sensor: String,

    /// Signed millidegrees Celsius.
    #[xml(attribute, name = "milliCelsius")]
    pub(super) temperature: i32,
}

/// The application's correlation header.
#[xml(read_only, ns = "urn:example:headers", extensions = ExtensionPolicy::Deny)]
struct Trace {
    /// Request identifier echoed in the response.
    #[xml(text)]
    id: String,
}

fn check_id(blocks: &[Header<Trace>], expected: &str) -> Result<(), &'static str> {
    match blocks {
        [block]
            if block.value.id == expected
                && block.must_understand
                && block.role == "urn:telemetry" =>
        {
            Ok(())
        }
        _ => Err("expected one matching ID"),
    }
}

pub(super) fn receive(wire: &[u8], expected: &str) -> Result<Reply<Report>, Error> {
    Receiver::new()
        .role("urn:telemetry")
        .decode_with::<Report, Trace>(wire, |blocks| check_id(blocks, expected))?
        .checked(Report::validate)
}
