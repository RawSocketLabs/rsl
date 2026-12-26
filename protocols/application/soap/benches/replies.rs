//! Measure complete calls including cleanup. Add `-- --raw` for every observation.
#![allow(
    clippy::print_stdout,
    reason = "The benchmark prints its measurement table"
)]

#[path = "../tests/data/mod.rs"]
mod data;
#[path = "../examples/soap_telemetry/model.rs"]
mod model;

use model::Report;
use soap::{Error, FaultCode, Reply, SOAP};
use std::{hint::black_box, time::Instant};
use xml::xml;

/// XML-only control. It checks report values but ignores the SOAP header.
#[xml(read_only, ns = SOAP, name = "Envelope")]
struct Wrapper {
    /// The service model used in every successful measurement.
    #[xml(wrapped, name = "Body")]
    report: Report,
}

fn wrapper(wire: &[u8]) -> Result<Reply<Report>, Error> {
    Reply::Success(Wrapper::decode_exact(wire)?.report).checked(Report::validate)
}

fn plain(wire: &[u8]) -> Result<Reply<Report>, Error> {
    soap::decode(wire)?.checked(Report::validate)
}

fn correlated(wire: &[u8]) -> Result<Reply<Report>, Error> {
    model::receive(wire, "report-42")
}

type Decode = fn(&[u8]) -> Result<Reply<Report>, Error>;

/// A small observable result lets the timer include dropping the full model.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Record count, batch sequence and last temperature.
    Success(usize, u64, i32),

    /// The requested operation returned a remote fault.
    Fault(FaultCode),

    /// Rejected before dispatch.
    Mandatory,

    /// Rejected after decoding the entire batch.
    Mixed,
}

fn run(decode: Decode, wire: &[u8]) -> Outcome {
    match black_box(decode(black_box(wire))) {
        Ok(Reply::Success(r)) => Outcome::Success(
            r.readings.len(),
            r.sequence,
            r.readings.last().unwrap().temperature,
        ),
        Ok(Reply::Fault(f)) => Outcome::Fault(f.code),
        Err(Error::MustUnderstand(_)) => Outcome::Mandatory,
        Err(Error::InvalidBody) => Outcome::Mixed,
        Err(e) => panic!("{e:?}"),
    }
}

fn measure(count: usize, warmups: usize, samples: usize, raw: bool) {
    let report = data::report(count);
    let (prefix, header) = report.split_once("<env:Header>").unwrap();
    let (_, body) = header.split_once("</env:Header>").unwrap();
    let without_headers = format!("{prefix}{body}");
    let mandatory = report.replace("urn:relay", &format!("{SOAP}/role/next"));
    let mixed = data::mixed(&report);
    let literal = report.replace(
        "<t:Report ",
        &format!("<t:Report env:encodingStyle='{SOAP}/encoding/none' "),
    );
    let mut cases: Vec<(&str, &str, Decode)> = vec![
        ("xml-wrapper", &report, wrapper),
        ("plain", &without_headers, plain),
        ("correlated", &report, correlated),
        ("literal-marker", &literal, correlated),
        ("mandatory", &mandatory, correlated),
        ("late-fault", &mixed, correlated),
    ];
    if count == 3 {
        cases.push((
            "fault",
            include_str!("../examples/data/fault.xml"),
            correlated,
        ));
    }
    let mut times = vec![Vec::with_capacity(5 * samples); cases.len()];
    for round in 0..5 {
        for offset in 0..cases.len() {
            let i = (round + offset) % cases.len();
            let (name, xml, decode) = cases[i];
            let wire = xml.as_bytes();
            let expected = match name {
                "fault" => Outcome::Fault(FaultCode::Sender),
                "mandatory" => Outcome::Mandatory,
                "late-fault" => Outcome::Mixed,
                _ => Outcome::Success(count, 42, i32::try_from(count).unwrap() - 4001),
            };
            for _ in 0..warmups {
                assert_eq!(run(decode, wire), expected);
            }
            for _ in 0..samples {
                let t = Instant::now();
                let result = run(decode, wire);
                times[i].push(t.elapsed().as_nanos());
                assert_eq!(result, expected);
            }
        }
    }
    for ((name, wire, _), mut elapsed) in cases.into_iter().zip(times) {
        let rows = if name == "fault" { 0 } else { count };
        let bytes = wire.len();
        if raw {
            for (i, ns) in elapsed.into_iter().enumerate() {
                println!(
                    "{name},{rows},{bytes},{},{},{ns}",
                    i / samples + 1,
                    i % samples + 1
                );
            }
        } else {
            elapsed.sort_unstable();
            let n = elapsed.len();
            let median = u128::midpoint(elapsed[n / 2 - 1], elapsed[n / 2]);
            let p99 = elapsed[(n * 99).div_ceil(100) - 1];
            let max = elapsed[n - 1];
            let slow = elapsed.iter().filter(|&&ns| ns >= 2 * median).count();
            println!("{name},{rows},{bytes},{n},{median},{p99},{max},{slow}");
        }
    }
}

fn main() {
    if cfg!(debug_assertions) {
        return;
    }
    let raw = std::env::args().any(|arg| arg == "--raw");
    if raw {
        println!("case,rows,bytes,round,sample,ns");
    } else {
        println!("case,rows,bytes,n,median_ns,p99_ns,max_ns,ge_2x");
    }
    measure(3, 1_000, 2_000, raw);
    measure(12_000, 50, 200, raw);
}
