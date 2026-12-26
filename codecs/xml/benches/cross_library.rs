//! Compare identical telemetry documents and isolate reader staging costs.
#![allow(
    clippy::print_stdout,
    reason = "Benchmark results are the executable output"
)]
use serde::{Deserialize, Serialize};
use std::{hint::black_box as bb, io::Read, time::Instant};
use xml::xml;

#[path = "external/rsl.rs"]
mod external;

/// One telemetry document with repeated, ordered children.
#[xml]
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Report {
    #[xml(name = "Reading")]
    #[serde(rename = "Reading")]
    rows: Vec<Reading>,
}

/// Owned row exercising attributes, escaped text and typed scalars.
#[xml]
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Reading {
    #[xml(attribute)]
    #[serde(rename = "@id")]
    id: u32,

    sensor: String,

    temperature: i32,

    enabled: bool,
}

const LARGE: u32 = 20_000;

fn fixture(count: u32) -> Report {
    Report {
        rows: (0..count)
            .map(|id| Reading {
                id,
                sensor: format!("Lab & Hall {id}"),
                temperature: i32::try_from(id % 1000).unwrap() - 20,
                enabled: id % 2 == 0,
            })
            .collect(),
    }
}

/// Exercise a blocking driver over the existing bounded record decoder.
fn records(mut input: impl Read, mut visit: impl FnMut(Reading)) {
    let mut stream = xml::Decoder::default()
        .records::<Reading>()
        .under(["Report"])
        .build()
        .unwrap();
    loop {
        let mut buffer = stream.receive_buffer(8192).unwrap();
        let n = input.read(&mut buffer).unwrap();
        if n == 0 {
            break;
        }
        buffer.commit(n).unwrap();
        while let Some(row) = stream.next_owned().unwrap() {
            visit(row);
        }
    }
    stream.finish().unwrap();
}

fn collect(input: impl Read) -> Report {
    let mut rows = Vec::new();
    records(input, |row| rows.push(row));
    Report { rows }
}

/// Inspect only the numeric reading IDs while validating the XML to EOF.
fn xml_ids(s: &str) -> (usize, u64) {
    reader_ids(xml::Reader::from_text(s))
}

fn reader_ids(mut reader: xml::Reader<'_>) -> (usize, u64) {
    let mut count = 0;
    let mut sum = 0;
    while let Some(event) = reader.next_event().unwrap() {
        if let xml::Event::Start(row) = event
            && row.name() == "Reading".into()
        {
            count += 1;
            sum += row.attribute("id").unwrap().parse::<u64>().unwrap();
        }
    }
    (count, sum)
}

/// The fixture uses unprefixed names and literal decimal IDs. The raw event
/// reader can ignore references and namespace bindings in the other fields.
fn quick_ids(s: &str) -> (usize, u64) {
    let mut reader = quick_xml::Reader::from_str(s);
    let mut count = 0;
    let mut sum = 0;
    loop {
        match reader.read_event().unwrap() {
            quick_xml::events::Event::Eof => return (count, sum),
            quick_xml::events::Event::Start(row) if row.name().as_ref() == "Reading" => {
                count += 1;
                let id = row.try_get_attribute("id").unwrap().unwrap();
                sum += id.value.parse::<u64>().unwrap();
            }
            _ => (),
        }
    }
}

fn check(model: &Report, s: &str) {
    assert_eq!(s, quick_xml::se::to_string(model).unwrap());
    assert_eq!(*model, xml::from_str::<Report>(s).unwrap());
    assert_eq!(*model, quick_xml::de::from_str::<Report>(s).unwrap());
    assert_eq!(
        *model,
        xml::from_reader::<Report>(&mut s.as_bytes()).unwrap()
    );
    assert_eq!(
        *model,
        quick_xml::de::from_reader::<_, Report>(s.as_bytes()).unwrap()
    );
    assert_eq!(*model, collect(s.as_bytes()));
    let ids = (
        model.rows.len(),
        model.rows.iter().map(|r| u64::from(r.id)).sum::<u64>(),
    );
    assert_eq!(xml_ids(s), ids);
    assert_eq!(quick_ids(s), ids);
    let doc = xml::Document::parse(s.as_bytes()).unwrap();
    let tree = roxmltree::Document::parse(s).unwrap();
    let root = tree.root_element();
    assert_eq!(doc.root().children().count(), model.rows.len());
    assert_eq!(root.children().count(), model.rows.len());
    for ((node, other), row) in doc.root().children().zip(root.children()).zip(&model.rows) {
        assert_eq!(node.child("sensor").unwrap().text().unwrap(), row.sensor);
        assert_eq!(
            other.first_element_child().unwrap().text().unwrap(),
            row.sensor
        );
    }
}

/// Feed a file directly so the process does not also retain the source string.
fn memory(mode: &str) {
    let mut input = std::io::stdin().lock();
    let report: Report = match mode {
        "reader" => xml::from_reader(&mut input).unwrap(),
        "quick-reader" => quick_xml::de::from_reader(&mut input).unwrap(),
        "collect" => collect(input),
        "drain" => {
            let mut count = 0;
            records(input, |row| {
                assert_eq!(row.id, count);
                bb(row);
                count += 1;
            });
            assert_eq!(count, LARGE);
            return;
        }
        "sized" => {
            // Controlled experiment with a known fixture length, no growth during reads.
            let len = std::env::args()
                .nth(3)
                .expect("missing byte count")
                .parse()
                .unwrap();
            let mut bytes = vec![0; len];
            input.read_exact(&mut bytes).unwrap();
            assert_eq!(input.read(&mut [0]).unwrap(), 0);
            xml::from_slice(&bytes).unwrap()
        }
        "model" => fixture(LARGE),
        "xml-text" | "quick-text" | "xml-index" | "roxmltree" => {
            let mut s = String::new();
            input.read_to_string(&mut s).unwrap();
            match mode {
                "xml-text" => xml::from_str(&s).unwrap(),
                "quick-text" => quick_xml::de::from_str(&s).unwrap(),
                "xml-index" => {
                    bb(xml::Document::parse(s.as_bytes()).unwrap());
                    return;
                }
                _ => {
                    bb(roxmltree::Document::parse(&s).unwrap());
                    return;
                }
            }
        }
        "input" => {
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes).unwrap();
            bb(bytes);
            return;
        }
        _ => panic!("unknown memory case {mode}"),
    };
    assert_eq!(report.rows.len(), LARGE as usize);
    bb(report);
}

fn compare(model: &Report, s: &str) {
    let cases: [(&str, &dyn Fn()); 12] = [
        ("xml-text", &|| {
            bb(xml::from_str::<Report>(bb(s)).unwrap());
        }),
        ("quick-text", &|| {
            bb(quick_xml::de::from_str::<Report>(bb(s)).unwrap());
        }),
        ("xml-write", &|| {
            bb(bb(model).to_xml().unwrap());
        }),
        ("quick-write", &|| {
            bb(quick_xml::se::to_string(bb(model)).unwrap());
        }),
        ("xml-ids", &|| {
            bb(xml_ids(bb(s)));
        }),
        ("quick-ids", &|| {
            bb(quick_ids(bb(s)));
        }),
        ("xml-index", &|| {
            bb(xml::Document::parse(bb(s.as_bytes())).unwrap());
        }),
        ("roxmltree", &|| {
            bb(roxmltree::Document::parse(bb(s)).unwrap());
        }),
        ("xml-reader", &|| {
            bb(xml::from_reader::<Report>(&mut bb(s.as_bytes())).unwrap());
        }),
        ("quick-reader", &|| {
            bb(quick_xml::de::from_reader::<_, Report>(bb(s.as_bytes())).unwrap());
        }),
        ("xml-collect", &|| {
            bb(collect(bb(s.as_bytes())));
        }),
        ("xml-drain", &|| {
            records(bb(s.as_bytes()), |row| {
                bb(row);
            });
        }),
    ];
    measure(model.rows.len(), s.len(), &cases);
}

const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "urn:example:inventory:v1";

/// A SOAP 1.2 envelope with a qualified inventory payload.
#[xml(ns = SOAP)]
#[derive(Deserialize, Debug, PartialEq)]
struct Envelope {
    #[xml(name = "Body")]
    #[serde(rename = "Body")]
    body: Body,
}

#[xml(ns = SOAP)]
#[derive(Deserialize, Debug, PartialEq)]
struct Body {
    #[xml(ns = DEVICE, name = "Device")]
    #[serde(rename = "Device")]
    devices: Vec<Device>,
}

/// Exercise an unqualified attribute, escaped text and qualified children.
#[xml(ns = DEVICE, rename_all = xml::Case::Pascal)]
#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Device {
    #[xml(attribute)]
    #[serde(rename = "@id")]
    id: u32,

    model: String,

    serial_number: u32,

    enabled: bool,
}

fn inventory(s: &str, mut visit: impl FnMut(Device)) -> usize {
    let mut stream = xml::Decoder::default()
        .records()
        .under([(SOAP, "Envelope"), (SOAP, "Body")])
        .window_bytes(16 * 1024)
        .build()
        .unwrap();
    for chunk in s.as_bytes().chunks(8192) {
        stream.receive(chunk).unwrap();
        while let Some(device) = stream.next_owned().unwrap() {
            visit(device);
        }
    }
    stream.finish().unwrap().records
}

fn inventory_fixture(count: u32) -> Envelope {
    let devices = (0..count)
        .map(|id| Device {
            id,
            model: format!("Field & Lab {id}"),
            serial_number: 100_000 + id,
            enabled: id % 2 == 0,
        })
        .collect();
    Envelope {
        body: Body { devices },
    }
}

fn inventory_encoder() -> xml::Encoder {
    xml::Encoder::new()
        .root_prefix(SOAP, "s")
        .unwrap()
        .root_prefix(DEVICE, "d")
        .unwrap()
}

fn soap(time: bool) {
    let model = inventory_fixture(12_000);
    let wire = inventory_encoder().indent(2).to_xml(&model).unwrap();
    let s = wire.as_str();
    assert_eq!(model, xml::from_str::<Envelope>(s).unwrap());
    assert_eq!(model, quick_xml::de::from_str::<Envelope>(s).unwrap());
    let mut expected = model.body.devices.iter();
    let count = inventory(s, |row| assert_eq!(Some(&row), expected.next()));
    assert_eq!(count, model.body.devices.len());
    assert!(expected.next().is_none());
    if time {
        measure(
            count,
            s.len(),
            &[
                ("xml-soap", &|| {
                    bb(xml::from_str::<Envelope>(bb(s)).unwrap());
                }),
                ("quick-soap", &|| {
                    bb(quick_xml::de::from_str::<Envelope>(bb(s)).unwrap());
                }),
                ("xml-soap-drain", &|| {
                    bb(inventory(bb(s), |row| {
                        bb(row);
                    }));
                }),
            ],
        );
    }
}

fn measure(rows: usize, bytes: usize, cases: &[(&str, &dyn Fn())]) {
    let mut samples = vec![Vec::new(); cases.len()];
    let iterations = (15_000 / rows).max(1);
    for round in 0..12 {
        for i in 0..cases.len() {
            let j = if round % 2 == 0 {
                i
            } else {
                cases.len() - 1 - i
            };
            let run = cases[j].1;
            let start = Instant::now();
            for _ in 0..iterations {
                run();
            }
            let ns = start.elapsed().as_nanos() / iterations as u128;
            if round > 0 {
                samples[j].push(ns);
            }
        }
    }
    println!("rows={rows} bytes={bytes} median_ns [min,max]");
    for ((name, _), mut times) in cases.iter().zip(samples) {
        times.sort_unstable();
        println!("{name} {} [{},{}]", times[5], times[0], times[10]);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--external") => external::run(args),
        Some("--fixture") => print!("{}", fixture(LARGE).to_xml().unwrap()),
        Some("--rss") => memory(&args.next().expect("missing memory case")),
        Some("--soap") => soap(!cfg!(debug_assertions)),
        mode @ (None | Some("--bench" | "--test")) => {
            let time = mode != Some("--test") && !cfg!(debug_assertions);
            for count in [1, 1024, LARGE] {
                let model = fixture(count);
                let s = model.to_xml().unwrap();
                check(&model, &s);
                if time {
                    compare(&model, &s);
                }
            }
            soap(time);
        }
        Some(other) => panic!("unknown option {other}"),
    }
}
