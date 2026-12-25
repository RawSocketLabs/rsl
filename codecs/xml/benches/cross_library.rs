//! Compare identical telemetry documents and isolate reader staging costs.
#![allow(
    clippy::print_stdout,
    reason = "Benchmark results are the executable output"
)]
use serde::{Deserialize, Serialize};
use std::{hint::black_box as bb, io::Read, time::Instant};
use xml::xml;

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
    let cases: [(&str, &dyn Fn()); 10] = [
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
    let mut samples = vec![Vec::new(); cases.len()];
    let iterations = (15_000 / model.rows.len()).max(1);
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
    println!(
        "rows={} bytes={} median_ns [min,max]",
        model.rows.len(),
        s.len()
    );
    for ((name, _), mut times) in cases.into_iter().zip(samples) {
        times.sort_unstable();
        println!("{name} {} [{},{}]", times[5], times[0], times[10]);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--fixture") => print!("{}", fixture(LARGE).to_xml().unwrap()),
        Some("--rss") => memory(&args.next().expect("missing memory case")),
        mode @ (None | Some("--bench" | "--test")) => {
            for count in [1, 1024, LARGE] {
                let model = fixture(count);
                let s = model.to_xml().unwrap();
                check(&model, &s);
                if mode != Some("--test") && !cfg!(debug_assertions) {
                    compare(&model, &s);
                }
            }
        }
        Some(other) => panic!("unknown option {other}"),
    }
}
