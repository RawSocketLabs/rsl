//! Client decisions for a correlated report. Both fixtures also pass W3C envelope XSD validation.
mod data;
#[path = "../examples/soap_telemetry/model.rs"]
mod model;

use model::{Report, SERVICE};
use soap::{Error, FaultCode, Reply};
use xml::Name;

const REPORT: &str = include_str!("../examples/data/report.xml");
const FAULT: &str = include_str!("../examples/data/fault.xml");

fn receive(wire: &[u8]) -> Result<Reply<Report>, Error> {
    model::receive(wire, "report-42")
}

#[test]
fn correlated_report_keeps_wire_order_and_values() {
    let Reply::Success(report) = receive(REPORT.as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(report.sequence, 42);
    let rows: Vec<_> = report
        .readings
        .iter()
        .map(|r| (r.sensor.as_str(), r.temperature))
        .collect();
    assert_eq!(
        rows,
        [("roof & east", -3250), ("乾燥室", 20875), ("rack-1", 22400)]
    );
}

#[test]
fn service_check_is_explicit_and_runs_only_for_success() {
    let bad = REPORT.replace("count=\"3\"", "count=\"0\"");
    assert!(matches!(
        soap::decode::<Report>(bad.as_bytes()),
        Ok(Reply::Success(_))
    ));
    assert_eq!(
        receive(bad.as_bytes()),
        Err(Error::Response("wrong record count"))
    );
    let fault = soap::decode::<Report>(FAULT.as_bytes()).unwrap();
    assert!(matches!(
        fault.checked(|_| panic!("fault reached service validator")),
        Ok(Reply::Fault(_))
    ));
}

#[test]
fn fault_dispatch_preserves_local_qnames_translations_and_detail() {
    let Reply::Fault(f) = receive(FAULT.as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(f.code, FaultCode::Sender);
    assert_eq!(f.subcodes.len(), 2);
    assert_eq!(f.subcodes[0].name(), Name::new(SERVICE, "UnknownSensor"));
    assert_eq!(
        f.subcodes[1].name(),
        Name::new("urn:example:inventory:v2", "Retired")
    );
    assert_eq!(f.reasons.len(), 2);
    assert_eq!(f.reasons[1].lang, "fr");
    assert_eq!(f.reasons[1].text, "Le capteur A & B a été retiré");
    assert_eq!(f.node.as_deref(), Some("urn:telemetry:gateway"));
    assert_eq!(f.role.as_deref(), Some("urn:telemetry"));
    let detail = xml::Document::parse(f.detail.as_ref().unwrap()).unwrap();
    let rejected = detail.root().child((SERVICE, "Rejected")).unwrap();
    assert_eq!(rejected.attribute("id").unwrap(), "42");
    assert_eq!(
        rejected.child((SERVICE, "Sensor")).unwrap().text().unwrap(),
        "A & B"
    );
}

#[test]
fn missing_duplicate_and_mismatched_correlation_fail_even_on_a_fault() {
    let trace = r#"<h:Trace env:role="urn:telemetry" env:mustUnderstand="1">report-42</h:Trace>"#;
    for bad in [
        REPORT.replace(trace, ""),
        REPORT.replace(trace, &trace.repeat(2)),
        REPORT.replace("report-42", "report-41"),
        FAULT.replace("report-42", "report-41"),
    ] {
        assert_eq!(
            receive(bad.as_bytes()),
            Err(Error::Header("expected one matching ID"))
        );
    }
}

#[test]
fn no_commit_on_an_incomplete_or_invalid_message() {
    let mut committed = Vec::new();
    let mut deliver = |input: &[u8]| {
        if let Ok(Reply::Success(report)) = receive(input) {
            committed.push(report.sequence);
            return true;
        }
        false
    };
    for n in 0..REPORT.trim_end().len() {
        assert!(!deliver(&REPORT.as_bytes()[..n]), "prefix {n}");
    }
    let fault = FAULT
        .split_once("<env:Body>")
        .unwrap()
        .1
        .split_once("</env:Body>")
        .unwrap()
        .0;
    for bad in [
        REPORT.replace("<env:Body>", &format!("<env:Body>{fault}")),
        REPORT.replace("</env:Body>", &format!("{fault}</env:Body>")),
        format!("{REPORT}<extra/>"),
        REPORT.replace("count=\"3\"", "count=\"2\""),
        REPORT.replace("urn:relay", "urn:telemetry"),
        FAULT.to_owned(),
    ] {
        assert!(!deliver(bad.as_bytes()), "{bad}");
    }
    assert!(deliver(REPORT.as_bytes()));
    assert_eq!(committed, [42]);
}

#[test]
fn validate_every_reading_and_reject_errors_after_the_last_of_twelve_thousand() {
    let wire = data::report(12_000);
    let Reply::Success(report) = receive(wire.as_bytes()).unwrap() else {
        panic!()
    };
    assert_eq!(report.sequence, 42);
    assert_eq!(report.readings.len(), 12_000);
    for (i, row) in report.readings.iter().enumerate() {
        let name = ["roof & east", "乾燥室", "rack"][i % 3];
        assert_eq!(row.sensor, format!("{name}-{i}"));
        assert_eq!(row.temperature, i32::try_from(i).unwrap() - 4000);
    }
    assert_eq!(
        receive(data::mixed(&wire).as_bytes()),
        Err(Error::InvalidBody)
    );
    assert_eq!(
        receive(wire.replace("rack-11999", " ").as_bytes()),
        Err(Error::Response("missing sensor name"))
    );
    assert!(
        receive(
            wire.replace("</env:Envelope>", "</env:Envelope><extra/>")
                .as_bytes()
        )
        .is_err()
    );
    assert!(
        receive(
            wire.replace("</t:Report>", "<v:Reading/></t:Report>")
                .as_bytes()
        )
        .is_err()
    );
}

#[test]
fn strict_application_descendants_ignore_only_soap_controls() {
    let expected = receive(REPORT.as_bytes()).unwrap();
    for attr in [
        "env:mustUnderstand='1'",
        "env:relay='invalid' env:role='next'",
        "env:encodingStyle='http://www.w3.org/2003/05/soap-envelope/encoding/none'",
    ] {
        let wire = REPORT.replace("<t:Reading ", &format!("<t:Reading {attr} "));
        assert_eq!(receive(wire.as_bytes()).as_ref(), Ok(&expected), "{attr}");
    }
    for attr in ["v:role='x'", "env:unexpected='1'", "mustUnderstand='true'"] {
        let wire = REPORT.replace("<t:Reading ", &format!("<t:Reading {attr} "));
        assert!(
            matches!(
                receive(wire.as_bytes()),
                Err(Error::Xml(xml::DecodeError::Unknown {
                    attribute: true,
                    ..
                }))
            ),
            "{attr}"
        );
    }
}
