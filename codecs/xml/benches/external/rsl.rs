//! Byte-oriented worker for the external comparison. Keep the original Rust
//! benchmark's validated-string path and its batched timings separate.
use super::{Envelope, Report, fixture, inventory_encoder, inventory_fixture, reader_ids};
use std::{
    hint::black_box,
    io::{self, Read, Write},
    process,
    time::Instant,
};
use xml::{Decoder, Document, Encoder, ExtensionPolicy, Reader, XmlDecode, XmlElement, XmlEncode};

/// Time single documents, including result destruction. Defer printing until
/// the end so a full stdout pipe cannot perturb the following observation.
fn measure<T>(warmups: usize, samples: usize, run: impl Fn() -> T) {
    let mut timings = Vec::with_capacity(samples);
    for _ in 0..warmups {
        drop(black_box(run()));
    }
    for _ in 0..samples {
        let start = Instant::now();
        drop(black_box(run()));
        timings.push(start.elapsed().as_nanos());
    }
    for ns in timings {
        println!("{ns}");
    }
}

/// Zero samples is an untimed round trip. Exit 3 means a decoder rejection,
/// distinct from a crash or an unexpected serialization failure.
fn binding<'a, T: XmlElement + XmlDecode<'a> + XmlEncode>(
    wire: &'a [u8],
    encoder: &Encoder,
    deny: bool,
    write: bool,
    warmups: usize,
    samples: usize,
) {
    let decoder = Decoder::builder()
        .extensions(ExtensionPolicy::Deny)
        .build()
        .unwrap();
    let decode = || {
        if deny {
            decoder.decode_exact::<T>(black_box(wire))
        } else {
            xml::from_slice::<T>(black_box(wire))
        }
    };
    if write || samples == 0 {
        let Ok(model) = decode() else {
            process::exit(3);
        };
        let encode = || encoder.to_vec(black_box(&model)).unwrap();
        if samples == 0 {
            io::stdout().write_all(&encode()).unwrap();
        } else {
            measure(warmups, samples, encode);
        }
    } else {
        measure(warmups, samples, || decode().unwrap());
    }
}

/// Exercise both validation paths on a W3C catalog input.
fn check_document(wire: &[u8]) {
    let mut reader = Reader::new(wire);
    let accepted = loop {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break true,
            Err(_) => break false,
        }
    };
    println!(
        "{} {}",
        u8::from(accepted),
        u8::from(Document::parse(wire).is_ok())
    );
}

/// See run.py for the worker protocol and the fixtures shared by all peers.
pub(super) fn run(mut args: impl Iterator<Item = String>) {
    let mut mode = args.next().unwrap();
    let deny = mode == "deny";
    if deny {
        mode = args.next().unwrap();
    }
    if matches!(mode.as_str(), "report" | "soap") {
        let count = args.next().unwrap().parse().unwrap();
        let bytes = if mode == "report" {
            fixture(count).to_bytes().unwrap()
        } else {
            inventory_encoder()
                .indent(2)
                .to_vec(&inventory_fixture(count))
                .unwrap()
        };
        io::stdout().write_all(&bytes).unwrap();
        return;
    }
    let size = args.next().unwrap().parse().unwrap();
    let mut wire = vec![0; size];
    let mut input = io::stdin().lock();
    input.read_exact(&mut wire).unwrap();
    assert_eq!(input.read(&mut [0]).unwrap(), 0);
    if mode == "xml-check" {
        return check_document(&wire);
    }
    let warmups = args.next().unwrap().parse().unwrap();
    let samples = args.next().unwrap().parse().unwrap();
    let write = mode.ends_with("-write");
    match mode.as_str() {
        "report-read" | "report-write" => {
            binding::<Report>(&wire, &Encoder::new(), deny, write, warmups, samples);
        }
        "soap-read" | "soap-write" => {
            binding::<Envelope>(&wire, &inventory_encoder(), deny, write, warmups, samples);
        }
        "ids" => {
            let scan = || reader_ids(Reader::new(black_box(&wire)));
            if samples == 0 {
                let (count, sum) = scan();
                println!("{count} {sum}");
            } else {
                measure(warmups, samples, scan);
            }
        }
        "tree" => {
            let parse = || Document::parse(black_box(&wire)).unwrap();
            if samples == 0 {
                let doc = parse();
                let mut sum = 0_u64;
                for (index, node) in doc.root().children().enumerate() {
                    let id = node.attribute("id").unwrap().parse::<usize>().unwrap();
                    assert_eq!(index, id);
                    assert_eq!(
                        node.child("sensor").unwrap().text().unwrap(),
                        format!("Lab & Hall {id}")
                    );
                    sum += id as u64;
                }
                println!("{} {sum}", doc.root().children().count());
            } else {
                measure(warmups, samples, parse);
            }
        }
        _ => panic!("unknown external workload {mode}"),
    }
}
