//! Run with `cargo bench -p xml --bench soap`. Times are per complete operation.
//! Fixed input isolates reader changes. Generated input tracks wire size too.
//! Validate measures UTF-8 and XML character checks only. Scan walks all events.
#![allow(
    clippy::print_stdout,
    reason = "Benchmark results are the executable output"
)]
#[path = "../examples/telemetry/mod.rs"]
mod telemetry;
use std::{hint::black_box as bb, time::Instant};
use xml::{Decoder, Fidelity, Reader, Writer, xml};
const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
#[xml(ns=SOAP)]
#[derive(PartialEq, Debug)]
struct Envelope {
    #[xml(name = "Body")]
    body: Body,
}
#[xml(ns=SOAP)]
#[derive(PartialEq, Debug)]
struct Body {
    #[xml(ns=DEVICE,name="Device")]
    devices: Vec<Device>,
}
#[xml(ns=DEVICE,rename_all=xml::Case::Pascal)]
#[derive(PartialEq, Debug)]
struct Device {
    manufacturer: String,
    model: String,
    serial_number: u32,
    enabled: bool,
}
/// Calibrate once, then time seven batches including result destruction.
fn bench<T>(name: &str, bytes: usize, mut f: impl FnMut() -> T) {
    let run = |f: &mut dyn FnMut() -> T, n| {
        let t = Instant::now();
        for _ in 0..n {
            bb(f());
        }
        t.elapsed().as_nanos() / n
    };
    let trial = run(&mut f, 64).max(1);
    let n = 20_000_000 / trial + 1;
    let mut v = [0; 7];
    for a in &mut v {
        *a = run(&mut f, n);
    }
    v.sort_unstable();
    println!("{name} {bytes} {} {} {}", v[3], v[0], v[6]);
}
fn scan(b: &[u8]) {
    let mut r = Reader::new(bb(b));
    while let Some(e) = r.next_event().unwrap() {
        bb(e);
    }
}
fn main() {
    if cfg!(debug_assertions) {
        return;
    }
    println!("case bytes median_ns min_ns max_ns");
    if std::env::args().any(|arg| arg == "--strings-only") {
        payloads();
        primitives();
        return;
    }
    if std::env::args().any(|arg| arg == "--record-encode-only") {
        record_encoding();
        return;
    }
    if std::env::args().any(|arg| arg == "--records-only") {
        records();
        return;
    }
    if std::env::args().any(|arg| arg == "--replay-only") {
        exact_buffers();
        preserved_rows();
        replay_order();
        return;
    }
    if std::env::args().any(|arg| arg == "--dispatch-only") {
        stream_dispatch();
        return;
    }
    if std::env::args().any(|arg| arg == "--scanner-only") {
        stream_spans();
        stream_closing_tags();
        receive_buffers();
        return;
    }
    if std::env::args().any(|arg| arg == "--receive-only") {
        receive_buffers();
        return;
    }
    if std::env::args().any(|arg| arg == "--xsi-only") {
        schema_types();
        return;
    }
    if std::env::args().any(|arg| arg == "--scalars-only") {
        scalar_fields();
        payloads();
        return;
    }
    if std::env::args().any(|arg| arg == "--bulk-only") {
        payloads();
        qualified_values();
        attribute_lookup();
        repeated_attributes();
        return;
    }
    if std::env::args().any(|arg| arg == "--fields-only") {
        service_messages();
        repeated_attributes();
        payloads();
        return;
    }
    service_messages();
    if std::env::args().any(|arg| arg == "--service-only") {
        schema_types();
        return;
    }
    records();
    record_encoding();
    stream_dispatch();
    receive_buffers();
    messages();
    exact_buffers();
    scalar_fields();
    qualified_values();
    schema_types();
    payloads();
    child_dispatch();
    element_names();
    closing_tags();
    stream_spans();
    stream_closing_tags();
    preserved_rows();
    replay_order();
    namespaces();
    repeated_attributes();
    attribute_lookup();
    writer_lookup();
    primitives();
}
/// Include allocation, escaping and parsing for bulk values and grouped lists.
fn payloads() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Hex {
        #[xml(text, hex)]
        data: Vec<u8>,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Blob {
        #[xml(text, base64)]
        data: Vec<u8>,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Groups {
        #[xml(list, chunk_size = 16)]
        values: Vec<u16>,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Text(String);

    macro_rules! measure {
        ($name:literal, $ty:ident, $value:expr) => {{
            let value = $value;
            let bytes = value.to_bytes().unwrap();
            assert_eq!($ty::decode_exact(&bytes).unwrap(), value);
            bench(concat!($name, "_encode"), bytes.len(), || {
                bb(&value).to_bytes().unwrap()
            });
            bench(concat!($name, "_decode"), bytes.len(), || {
                $ty::decode_exact(bb(&bytes)).unwrap()
            });
            let text = std::str::from_utf8(&bytes).unwrap();
            assert_eq!(xml::from_str::<$ty>(text).unwrap(), value);
            bench(concat!($name, "_str"), bytes.len(), || {
                xml::from_str::<$ty>(bb(text)).unwrap()
            });
        }};
    }
    let data = (0..=255).collect::<Vec<u8>>().repeat(128);
    measure!("hex", Hex, Hex { data: data.clone() });
    measure!("base64", Blob, Blob { data });
    measure!(
        "groups",
        Groups,
        Groups {
            values: (0..4096).collect()
        }
    );
    measure!(
        "sparse",
        Text,
        Text(format!("{}&", "測".repeat(340)).repeat(64))
    );
    measure!(
        "sparse_ascii",
        Text,
        Text(format!("{}&", "x".repeat(4096)).repeat(16))
    );
    measure!(
        "burst",
        Text,
        Text(format!("{}{}", "x".repeat(8192), "<>&".repeat(8192)))
    );
    measure!("unicode_text", Text, Text("Δabc".repeat(13107)));
    measure!("plain_text", Text, Text("a".repeat(65536)));
    measure!("escaped_text", Text, Text("測<&>abc".repeat(8192)));
}

/// Exercise full-width integer formatting and strings larger than the inline buffer.
fn scalar_fields() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Scalars<'a> {
        numbers: Vec<i128>,
        labels: Vec<&'a str>,
    }

    #[xml]
    #[derive(Debug, PartialEq, Clone)]
    struct Entry {
        #[xml(attribute)]
        code: String,

        #[xml(text)]
        label: String,
    }

    #[xml]
    #[derive(Debug, PartialEq)]
    struct Batch {
        entries: Vec<Entry>,
    }

    #[xml]
    #[derive(Debug, PartialEq)]
    struct Readings {
        values: Vec<u32>,
    }

    boolean_fields();
    let readings = Readings {
        values: (0..1024).map(|i| i * 1_000_003).collect(),
    };
    let wire = readings.to_bytes().unwrap();
    assert_eq!(Readings::decode_exact(&wire).unwrap(), readings);
    bench("scalar_u32", wire.len(), || {
        bb(&readings).to_bytes().unwrap()
    });

    for len in [4, 15, 16, 40, 41, 1024, 65536] {
        let entry = Entry {
            code: "x".repeat(len),
            label: format!("{}&測", "a".repeat(len - 4)),
        };
        let batch = Batch {
            entries: vec![entry; 1024.min(65536 / len)],
        };
        let expected = batch.to_bytes().unwrap();
        assert_eq!(Batch::decode_exact(&expected).unwrap(), batch);
        let mut buffer = Vec::with_capacity(expected.len());
        bench(&format!("scalar_strings_{len}"), expected.len(), || {
            buffer.clear();
            bb(&batch).encode_into(&mut buffer).unwrap();
            bb(&buffer);
        });
        assert_eq!(buffer, expected);
    }

    // Hold wire capacity constant so destination growth cannot mask escape costs.
    let sparse = format!("{}&", "x".repeat(255));
    for (case, code, label) in [
        ("dense_attribute", "<>&\"\t\r\n".repeat(9362), "ok".into()),
        (
            "sparse_attribute",
            format!("{}\t", "測".repeat(340)).repeat(64),
            "ok".into(),
        ),
        ("per_block", "id".into(), sparse.repeat(256)),
        (
            "transition",
            "id".into(),
            format!("{}{}", "&".repeat(256), sparse.repeat(31)).repeat(8),
        ),
        (
            "alternating",
            "id".into(),
            format!("{}{}", "&".repeat(256), "x".repeat(256)).repeat(128),
        ),
    ] {
        let entry = Entry { code, label };
        let expected = entry.to_bytes().unwrap();
        assert_eq!(Entry::decode_exact(&expected).unwrap(), entry);
        let mut out = Vec::with_capacity(expected.len());
        bench(&format!("escape_{case}"), expected.len(), || {
            out.clear();
            bb(&entry).encode_into(&mut out).unwrap();
            bb(&out);
        });
        assert_eq!(out, expected);
    }

    let values = Scalars {
        numbers: [i128::MIN, -42, 0, i128::MAX].repeat(128),
        labels: vec!["a borrowed string longer than forty UTF-8 bytes"; 512],
    };
    let bytes = values.to_bytes().unwrap();
    assert_eq!(Scalars::decode_exact(&bytes).unwrap(), values);
    let mut out = Vec::with_capacity(bytes.len());
    bench("scalar_encode", bytes.len(), || {
        out.clear();
        bb(&values).encode_into(&mut out).unwrap();
        bb(&out);
    });
    assert_eq!(out, bytes);
    bench("scalar_decode", bytes.len(), || {
        Scalars::decode_exact(bb(&bytes)).unwrap()
    });
}

/// Reuse storage for a validated archive. Include both copying and rejecting
/// a short destination so copying before the size check is visible.
fn exact_buffers() {
    let decoder = Envelope::decoder()
        .fidelity(Fidelity::Exact)
        .build()
        .unwrap();
    for n in [1, 128] {
        let wire = device_report(n);
        let input = wire.as_bytes();
        let archive = decoder.capture_exact(input).unwrap();
        let mut out = Vec::with_capacity(input.len());
        bench(&format!("exact_append_{n}"), input.len(), || {
            out.clear();
            bb(&archive).encode_into(&mut out).unwrap();
            bb(&out);
        });
        assert_eq!(out, input);
        out.fill(0);
        bench(&format!("exact_slice_{n}"), input.len(), || {
            bb(&archive).encode_slice(bb(&mut out)).unwrap()
        });
        assert_eq!(out, input);

        // A single capacity check can round down to zero nanoseconds.
        let short = &mut out[1..];
        bench(&format!("exact_short_16x_{n}"), input.len(), || {
            for _ in 0..16 {
                bb(bb(&archive).encode_slice(bb(&mut *short)).unwrap_err());
            }
        });
        assert_eq!(out, input);
    }
}

/// Measure sibling growth separately from replay of retained scalar spellings.
fn preserved_rows() {
    #[xml(fidelity=Fidelity::Preserved)]
    #[derive(Debug, PartialEq)]
    struct Rows {
        row: Vec<Row>,
    }

    #[xml]
    #[derive(Debug, PartialEq)]
    struct Row {
        x: Vec<u32>,
    }

    for (case, widths) in [
        ("small", &[4, 4][..]),
        ("repeat", &[5, 5]),
        ("wide", &[17, 17]),
        ("uneven", &[17, 1]),
        ("edge", &[8, 1]),
        ("rounded", &[9, 10]),
        ("jitter", &[17, 18]),
        ("jump", &[5, 17]),
        ("ramp", &(1..=32).collect::<Vec<_>>()),
    ] {
        let widths: Vec<_> = widths.iter().copied().cycle().take(128).collect();
        let mut input = String::from("<Rows>");
        for &width in &widths {
            input.push_str("<row>");
            for _ in 0..width {
                input.push_str("<x>0&#49;</x>");
            }
            input.push_str("</row>");
        }
        input.push_str("</Rows>");
        let bytes = input.as_bytes();
        let captured = Rows::capture_exact(bytes).unwrap();
        assert_eq!(captured.to_bytes().unwrap(), bytes);
        assert_eq!(captured.row.len(), widths.len());
        for (row, width) in captured.row.iter().zip(widths) {
            assert_eq!(row.x, vec![1; width]);
        }
        bench(&format!("captureRows_{case}"), bytes.len(), || {
            Rows::capture_exact(bb(bytes)).unwrap()
        });
        if matches!(case, "repeat" | "wide") {
            bench(&format!("roundTripRows_{case}"), bytes.len(), || {
                Rows::capture_exact(bb(bytes)).unwrap().to_bytes().unwrap()
            });
            let name = if case == "repeat" {
                "replayRows"
            } else {
                "replayRows_wide"
            };
            bench(name, bytes.len(), || bb(&captured).to_bytes().unwrap());
        }
    }
}

/// Compare contiguous output with runs interrupted by extensions or by
/// modeled fields emitted in a different order from the source.
fn replay_order() {
    #[xml(fidelity=Fidelity::Preserved, extensions=xml::ExtensionPolicy::Preserve)]
    struct Batch {
        x: Vec<u32>,
        y: Vec<u32>,
    }
    let x = "<x>0&#49;</x>";
    let y = "<y>02</y>";
    for (case, body) in [
        ("adjacent", format!("{}{}", x.repeat(256), y.repeat(256))),
        (
            "late",
            format!("{}{}{}", x.repeat(255), y.repeat(256), "<x>001</x>"),
        ),
        ("reordered", format!("{}{}", y.repeat(256), x.repeat(256))),
        ("interleaved", format!("{x}{y}").repeat(256)),
        ("extensions", format!("{x}{x}<extra/>{y}{y}").repeat(128)),
    ] {
        let input = format!("<Batch>{body}</Batch>");
        let bytes = input.as_bytes();
        let captured = Batch::capture_exact(bytes).unwrap();
        assert_eq!(captured.to_bytes().unwrap(), bytes);
        bench(&format!("replay_{case}"), bytes.len(), || {
            bb(&captured).to_bytes().unwrap()
        });
        bench(&format!("roundTrip_{case}"), bytes.len(), || {
            Batch::capture_exact(bb(bytes)).unwrap().to_bytes().unwrap()
        });
    }
}

/// Include one vendor attribute and one opaque child per device.
fn vendor_round_trip(n: usize, x: &str, msg: &Envelope) {
    let vendor = x.replace(
        "<d:Device>",
        "<d:Device xmlns:v='urn:v' v:id='1'><v:Extra>abc</v:Extra>",
    );
    let vendor = vendor.as_bytes();
    let keep = Envelope::decoder()
        .extensions(xml::ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Preserved)
        .build()
        .unwrap();
    let captured = keep.capture_exact(vendor).unwrap();
    let replay = captured.to_bytes().unwrap();
    assert_eq!(
        keep.capture_exact(&replay).unwrap().extensions().len(),
        2 * n
    );
    assert_eq!(Envelope::decode_exact(&replay).unwrap(), *msg);
    bench(&format!("captureVendor{n}"), vendor.len(), || {
        keep.capture_exact(bb(vendor)).unwrap()
    });
    bench(&format!("replayVendor{n}"), replay.len(), || {
        bb(&captured).to_bytes().unwrap()
    });
    bench(&format!("roundTripVendor{n}"), vendor.len(), || {
        keep.capture_exact(bb(vendor)).unwrap().to_bytes().unwrap()
    });
}

/// Compare identical prefix spellings with local and document-wide bindings.
fn prefix_placement(n: usize, msg: &Envelope) {
    let local = xml::Encoder::new()
        .prefix(SOAP, "s")
        .unwrap()
        .prefix(DEVICE, "d")
        .unwrap();
    let root = xml::Encoder::new()
        .root_prefix(SOAP, "s")
        .unwrap()
        .root_prefix(DEVICE, "d")
        .unwrap();
    for (case, encoder) in [("local", local), ("root", root)] {
        let wire = encoder.to_vec(msg).unwrap();
        assert_eq!(Envelope::decode_exact(&wire).unwrap(), *msg);
        assert_eq!(
            std::str::from_utf8(&wire)
                .unwrap()
                .matches("xmlns:d=")
                .count(),
            if case == "root" { 1 } else { n }
        );
        let mut out = Vec::with_capacity(wire.len());
        bench(&format!("placement_{case}_encode{n}"), wire.len(), || {
            out.clear();
            encoder.encode_into(bb(msg), &mut out).unwrap();
            bb(&out);
        });
        assert_eq!(out, wire);
        bench(&format!("placement_{case}_round{n}"), wire.len(), || {
            encoder
                .to_vec(&Envelope::decode_exact(bb(&wire)).unwrap())
                .unwrap()
        });
    }
}

fn navigation(n: usize, b: &[u8]) {
    bench(&format!("document{n}"), b.len(), || {
        xml::Document::parse(bb(b)).unwrap()
    });
    let doc = xml::Document::parse(b).unwrap();
    let body = doc.root().child((SOAP, "Body")).unwrap();
    assert_eq!(body.children().count(), n);
    bench(&format!("navigate{n}"), b.len(), || {
        for device in bb(body).children_named((DEVICE, "Device")) {
            bb(device.child((DEVICE, "Model")).unwrap().text().unwrap());
        }
    });
}

fn messages() {
    for n in [1, 8, 9, 128] {
        let x = device_report(n);
        let b = x.as_bytes();
        let msg = Envelope::decode_exact(b).unwrap();
        assert_eq!(msg.body.devices.len(), n);
        let wire = msg.to_bytes().unwrap();
        assert_eq!(Envelope::decode_exact(&wire).unwrap(), msg);
        let preserved = Envelope::decoder()
            .fidelity(Fidelity::Preserved)
            .build()
            .unwrap();
        if matches!(n, 8 | 9) {
            // Exercise both sides of the replay lookup threshold.
            let captured = preserved.capture_exact(b).unwrap();
            assert_eq!(
                Envelope::decode_exact(&captured.to_bytes().unwrap()).unwrap(),
                msg
            );
            bench(&format!("replayBoundary{n}"), b.len(), || {
                bb(&captured).to_bytes().unwrap()
            });
            continue;
        }
        bench(&format!("roundTrip{n}"), b.len(), || {
            Envelope::decode_exact(bb(b)).unwrap().to_bytes().unwrap()
        });
        bench(&format!("roundTripPreserved{n}"), b.len(), || {
            preserved.capture_exact(bb(b)).unwrap().to_bytes().unwrap()
        });
        vendor_round_trip(n, &x, &msg);
        navigation(n, b);
        let pretty = xml::Encoder::new().indent(2).to_vec(&msg).unwrap();
        assert_eq!(Envelope::decode_exact(&pretty).unwrap(), msg);
        bench(&format!("pretty{n}"), pretty.len(), || {
            Envelope::decode_exact(bb(&pretty)).unwrap()
        });
        prefix_placement(n, &msg);
        let mut out = Vec::with_capacity(wire.len());
        let mut write = || {
            out.clear();
            bb(&msg).encode_into(&mut out).unwrap();
            bb(&out);
        };
        write();
        bench(&format!("encode{n}"), wire.len(), write);
        assert_eq!(out, wire);
        bench(&format!("streamwhole{n}"), b.len(), || {
            let mut s = Decoder::default().stream();
            s.receive(bb(b)).unwrap();
            s.next_owned::<Envelope>().unwrap().unwrap()
        });
        bench(&format!("prefix{n}"), b.len(), || {
            xml::decode_prefix::<Envelope>(bb(b)).unwrap()
        });
        bench(&format!("scan{n}"), b.len(), || scan(b));
        bench(&format!("validate{n}"), b.len(), || Reader::new(bb(b)));
        bench(&format!("decode{n}"), b.len(), || {
            Envelope::decode_exact(bb(b)).unwrap()
        });
        bench(&format!("generated{n}"), wire.len(), || {
            Envelope::decode_exact(bb(&wire)).unwrap()
        });
        bench(&format!("stream{n}"), b.len(), || {
            let mut s = Decoder::default().stream();
            for c in bb(b).chunks(256) {
                s.receive(c).unwrap();
                if let Some(m) = s.next_owned::<Envelope>().unwrap() {
                    return m;
                }
            }
            panic!()
        });
        for mode in [Fidelity::Semantic, Fidelity::Preserved, Fidelity::Exact] {
            let d = Envelope::decoder().fidelity(mode).build().unwrap();
            bench(&format!("capture{mode:?}{n}"), b.len(), || {
                d.capture_exact(bb(b)).unwrap()
            });
            let v = d.capture_exact(b).unwrap();
            let replay = v.to_bytes().unwrap();
            assert_eq!(Envelope::decode_exact(&replay).unwrap(), msg);
            bench(&format!("replay{mode:?}{n}"), replay.len(), || {
                bb(&v).to_bytes().unwrap()
            });
        }
    }
}
#[xml(read_only)]
struct X(String);

fn primitives() {
    for n in [8, 32, 64, 128] {
        let attrs = (0..n).map(|i| format!("a{i:03}")).collect::<Vec<_>>();
        let mut out = Vec::new();
        let mut wr = || {
            out.clear();
            let mut w = Writer::new(&mut out);
            w.start("R").unwrap();
            for k in bb(&attrs) {
                w.attribute(k.as_str(), "1").unwrap();
            }
            w.end().unwrap();
            w.finish().unwrap();
            bb(&out);
        };
        wr();
        bench(&format!("attrwrite{n}"), n * 9 + 4, wr);
        bench(&format!("attrread{n}"), out.len(), || scan(&out));
    }
    let invalid = format!("<X>{}\u{ffff}</X>", "x".repeat(262_144));
    bench("invalid_tail", invalid.len(), || {
        Reader::new(bb(invalid.as_bytes()))
            .next_event()
            .unwrap_err()
    });
    let bom = format!("\u{feff}<X>{}</X>", "x".repeat(262_144));
    bench("bomvalidate", bom.len(), || Reader::new(bb(bom.as_bytes())));
    let non_ascii = format!("<X>{}</X>", "Δabc".repeat(52_428));
    bench("utf8validate", non_ascii.len(), || {
        Reader::new(bb(non_ascii.as_bytes()))
    });
    bench("utf8text", non_ascii.len(), || scan(non_ascii.as_bytes()));
    let x = format!("<X>{}</X>", "x".repeat(262_144));
    bench("text", x.len(), || scan(x.as_bytes()));
    bench("streamtext", x.len(), || {
        let mut stream = Decoder::default().stream();
        for chunk in bb(x.as_bytes()).chunks(4096) {
            stream.receive(chunk).unwrap();
            if let Some(value) = stream.next_owned::<X>().unwrap() {
                return value.0;
            }
        }
        panic!()
    });
    bench("ascii_utf8_only", x.len(), || {
        std::str::from_utf8(bb(x.as_bytes())).unwrap()
    });
    bench("textvalidate", x.len(), || Reader::new(bb(x.as_bytes())));
}

/// Compare complete closing names, the whitespace fallback, and names split
/// just after the slash on every repeated child.
fn stream_closing_tags() {
    #[xml(read_only)]
    #[derive(Debug)]
    struct Rows {
        #[xml(name = "SerialNumber")]
        values: Vec<u32>,
    }

    let item = "<SerialNumber>123</SerialNumber>";
    let input = format!("<Rows>{}</Rows>", item.repeat(512));
    let spaced = input.replace("</SerialNumber>", "</SerialNumber >");
    for (case, bytes) in [("exact", input.as_bytes()), ("space", spaced.as_bytes())] {
        let (rows, tail) = Rows::decode_prefix(bytes).unwrap();
        assert_eq!(rows.values, vec![123; 512]);
        assert_eq!(tail, b"");
        bench(&format!("stream_close_{case}"), bytes.len(), || {
            Rows::decode_prefix(bb(bytes)).unwrap()
        });
    }
    let split = input.find("</").unwrap() + 2;
    bench("stream_close_split", input.len(), || {
        let mut stream = Decoder::default().stream();
        let (first, rest) = bb(input.as_bytes()).split_at(split);
        stream.receive(first).unwrap();
        assert!(stream.next_owned::<Rows>().unwrap().is_none());
        for chunk in rest.chunks(item.len()) {
            stream.receive(chunk).unwrap();
            if let Some(rows) = stream.next_owned::<Rows>().unwrap() {
                return rows;
            }
        }
        panic!()
    });
    for (case, end) in [("mismatch", "</RowsExtra>"), ("truncated", "</Row")] {
        let bad = format!("<Rows>{end}");
        bench(&format!("stream_close_{case}"), bad.len(), || {
            Rows::decode_prefix(bb(bad.as_bytes())).unwrap_err()
        });
    }
}

/// Compare explicit, synthetic and whitespace-terminated ends at fixed element count.
fn closing_tags() {
    for (case, item, count) in [
        ("short", "<x>123</x>", 512),
        ("long", "<SerialNumber>123</SerialNumber>", 512),
        ("space", "<SerialNumber>123</SerialNumber >", 512),
        ("empty", "<x/>", 512),
        (
            "nested",
            "<a><b><c><d><e><f><g><h></h></g></f></e></d></c></b></a>",
            64,
        ),
    ] {
        let input = format!("<r>{}</r>", item.repeat(count));
        bench(&format!("close_{case}"), input.len(), || {
            scan(input.as_bytes());
        });
    }
}

/// Isolate start-name scanning and the immediate closing delimiter.
fn element_names() {
    for (case, name, suffix) in [
        ("short", "x", ""),
        ("local", "SerialNumber", ""),
        ("prefixed", "d:SerialNumber", ""),
        ("punctuation", "d:_Model-1.2", ""),
        ("spaced", "d:SerialNumber", " "),
        ("attribute", "d:SerialNumber", " id='1'"),
        ("unicode", "d:製造番号", ""),
    ] {
        let item = format!("<{name}{suffix}>42</{name}>");
        let input = format!("<r xmlns:d='urn:test'>{}</r>", item.repeat(512));
        bench(&format!("qname_{case}"), input.len(), || {
            scan(input.as_bytes());
        });
    }
}

/// Compare implicit empty names with an inherited default and explicit resets.
fn namespaces() {
    for (name, root, record) in [
        (
            "unqualified",
            "<root>",
            r#"<item id="1"><value>42</value></item>"#,
        ),
        (
            "default",
            "<root xmlns='urn:test'>",
            r#"<item id="1"><value>42</value></item>"#,
        ),
        (
            "reset",
            "<root xmlns='urn:test'>",
            r#"<item xmlns="" id="1"><value>42</value></item>"#,
        ),
    ] {
        let input = format!("{root}{}</root>", record.repeat(256));
        bench(name, input.len(), || scan(input.as_bytes()));
    }
}

/// Compare sibling scans with no attributes, common counts and vector growth.
/// The single-tag attrread cases measure initial allocation separately.
fn repeated_attributes() {
    use std::fmt::Write;

    #[xml]
    struct Rows {
        row: Vec<Row>,
    }
    #[xml]
    struct Row {
        #[xml(attribute, name = "a0")]
        id: u32,
    }

    for count in [0, 1, 2, 4, 5, 8, 16] {
        let mut row = String::from("<row");
        for i in 0..count {
            write!(row, " a{i}='1'").unwrap();
        }
        row.push_str("/>");
        let input = format!("<Rows>{}</Rows>", row.repeat(256));
        let bytes = input.as_bytes();
        bench(&format!("attr_siblings_{count}"), bytes.len(), || {
            scan(bytes);
        });
        if count == 1 {
            let rows = Rows::decode_exact(bytes).unwrap();
            assert_eq!(rows.row.len(), 256);
            assert!(rows.row.iter().all(|row| row.id == 1));
            bench("attr_decode_256", bytes.len(), || {
                Rows::decode_exact(bb(bytes)).unwrap()
            });
            let strict = Rows::decoder()
                .extensions(xml::ExtensionPolicy::Deny)
                .build()
                .unwrap();
            assert_eq!(strict.decode_exact(bytes).unwrap().row.len(), 256);
            bench("attr_strict_256", bytes.len(), || {
                strict.decode_exact(bb(bytes)).unwrap()
            });
            let capture = Rows::decoder()
                .fidelity(Fidelity::Preserved)
                .build()
                .unwrap();
            let saved = capture.capture_exact(bytes).unwrap();
            assert_eq!(saved.to_bytes().unwrap(), bytes);
            bench("attr_capture_256", bytes.len(), || {
                capture.capture_exact(bb(bytes)).unwrap()
            });
        }
    }
}

/// Isolate prefix lookup, expanded-name comparisons and collision fallback.
fn attribute_lookup() {
    use std::fmt::Write;

    let mut declarations = String::new();
    for i in 0..64 {
        write!(declarations, " xmlns:p{i:02}='urn:{i}'").unwrap();
    }
    for case in ["oldest", "newest", "mixed", "same_local"] {
        let mut row = String::from("<i");
        for i in 0..64 {
            let prefix = match case {
                "oldest" => 0,
                "newest" => 63,
                _ => i,
            };
            if case == "same_local" {
                write!(row, " p{prefix:02}:id='1'").unwrap();
            } else {
                write!(row, " p{prefix:02}:a{i:03}='1'").unwrap();
            }
        }
        row.push_str("/>");
        let input = format!("<r{declarations}>{}</r>", row.repeat(32));
        bench(&format!("attr_prefix_{case}"), input.len(), || {
            scan(input.as_bytes());
        });
    }

    // Repeated suffixes and a forced collision in the sampled prefix bytes.
    for (case, stem, suffix) in [
        ("suffix", "p", "end"),
        ("shared", "common", "end"),
        ("collision", "p", "commonsuffix"),
    ] {
        let mut source = String::from("<r");
        let mut row = String::from("<i");
        for i in 0..64 {
            write!(source, " xmlns:{stem}{i}{suffix}='urn:{i}'").unwrap();
            write!(row, " {stem}{i}{suffix}:id='1'").unwrap();
        }
        write!(source, ">{}</r>", format!("{row}/>").repeat(32)).unwrap();
        let document = xml::Document::parse(source.as_bytes()).unwrap();
        assert_eq!(document.root().children().count(), 32);
        bench(&format!("attr_prefix_{case}"), source.len(), || {
            scan(source.as_bytes());
        });
    }

    // Aa and BB contribute the same value to a base-31 fingerprint.
    let mut collisions = String::from("<r");
    for i in 0..128 {
        collisions.push(' ');
        for bit in 0..7 {
            collisions.push_str(if i & (1 << bit) == 0 { "Aa" } else { "BB" });
        }
        collisions.push_str("='1'");
    }
    collisions.push_str("/>");
    bench("attr_collisions", collisions.len(), || {
        scan(collisions.as_bytes());
    });

    for (name, count) in [("early", 1), ("late", 127)] {
        let mut input = String::from("<r");
        for i in 0..count {
            write!(input, " a{i:03}='1'").unwrap();
        }
        input.push_str(" a000='2'/>");
        let reject = || {
            Reader::new(bb(input.as_bytes()))
                .next_event()
                .unwrap_err()
                .kind
        };
        assert_eq!(reject(), xml::ErrorKind::Duplicate);
        bench(&format!("attr_duplicate_{name}"), input.len(), reject);
    }
}

/// Measure complete documents including configured prefix selection.
fn writer_lookup() {
    use xml::{ElementWriter, EncodeError, Encoder, Match, Name, XmlElement, XmlEncode};

    struct Row(Vec<(String, String)>);
    impl XmlEncode for Row {
        fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
            for (uri, local) in &self.0 {
                out.attribute((uri.as_str(), local.as_str()), "x")?;
            }
            Ok(())
        }
    }
    struct Rows(Row, usize);
    impl XmlElement for Rows {
        fn element_name(&self) -> Name<'_> {
            Name::new("", "rows")
        }
        fn match_name(name: Name<'_>) -> Match {
            if name == Name::new("", "rows") {
                Match::Exact
            } else {
                Match::None
            }
        }
    }
    impl XmlEncode for Rows {
        fn xml_encode(&self, out: &mut ElementWriter<'_>) -> Result<(), EncodeError> {
            for _ in 0..self.1 {
                out.element("row", &self.0)?;
            }
            Ok(())
        }
    }
    let mut configured = Encoder::new();
    for i in (0..64).rev() {
        configured = configured
            .prefix(&format!("urn:{i:02}"), &format!("p{i}"))
            .unwrap();
    }
    for (case, width, count, encoder) in [
        ("siblings", 1, 256, Encoder::new()),
        ("generated", 64, 16, Encoder::new()),
        (
            "preferred",
            64,
            16,
            Encoder::new().prefix("urn:00", "p").unwrap(),
        ),
        ("repeated", 64, 16, configured.clone()),
        ("mixed", 64, 16, configured),
    ] {
        let names = (0..width)
            .map(|i| {
                let uri = match case {
                    "siblings" => String::new(),
                    "mixed" => format!("urn:{i:02}"),
                    _ => "urn:00".into(),
                };
                (uri, format!("a{i:03}"))
            })
            .collect();
        let rows = Rows(Row(names), count);
        let mut out = encoder.to_vec(&rows).unwrap();
        scan(&out);
        bench(&format!("writer_{case}"), out.len(), || {
            out.clear();
            encoder.encode_into(bb(&rows), &mut out).unwrap();
            bb(&out);
        });
    }

    let keys = (0..512).map(|i| format!("a{i:03}")).collect::<Vec<_>>();
    let mut out = Vec::new();
    for width in [16, 17, 512] {
        let mut write = || {
            out.clear();
            let mut writer = Writer::new(&mut out);
            writer.start("r").unwrap();
            for key in bb(&keys[..width]) {
                writer.attribute(key.as_str(), "x").unwrap();
            }
            assert_eq!(
                writer.attribute("a000", "x").unwrap_err().kind,
                xml::ErrorKind::Duplicate
            );
            writer.attribute("ok", "x").unwrap();
            writer.end().unwrap();
            writer.finish().unwrap();
            bb(&out).len()
        };
        let bytes = write();
        bench(&format!("writer_recover_{width}"), bytes, write);
    }
}

/// Compare event scanning, subtree skipping and typed child dispatch on the
/// same document. Mixed content exercises the general event loop.
fn child_dispatch() {
    #[xml(read_only)]
    #[derive(Debug)]
    struct Rows {
        x: Vec<u32>,
    }

    #[xml(read_only, name = "Rows")]
    struct Ignored;

    for (case, item) in [
        ("plain", "<x>123</x>"),
        ("indented", "\n  <x>123</x>"),
        ("escaped", "<x>1&#50;3</x>"),
        ("mixed", "<x>1<!-- -->2<![CDATA[3]]></x>"),
        ("attribute", "<x id='1'>123</x>"),
    ] {
        let input = format!("<Rows>{}</Rows>", item.repeat(512));
        let bytes = input.as_bytes();
        assert_eq!(Rows::decode_exact(bytes).unwrap().x, vec![123; 512]);
        bench(&format!("child_{case}"), bytes.len(), || {
            Rows::decode_exact(bb(bytes)).unwrap()
        });
        if case == "plain" {
            bench("child_scan", bytes.len(), || scan(bytes));
            bench("child_ignore", bytes.len(), || {
                Ignored::decode_exact(bb(bytes)).unwrap()
            });
        }
    }
    for (case, end) in [
        ("reference", "1&#zz;</x></Rows>"),
        ("mismatch", "123</y></Rows>"),
        ("truncated", "123</x"),
        ("nested", "<y/></x></Rows>"),
    ] {
        let input = format!("<Rows><x>{end}");
        bench(&format!("child_error_{case}"), input.len(), || {
            Rows::decode_exact(bb(input.as_bytes())).unwrap_err()
        });
    }
}

/// Compare scalar binding resolution, generated spelling and repeated URI sharing.
fn qualified_values() {
    #[xml(ns=SOAP,rename_all=xml::Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct Code {
        value: xml::QName,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Types {
        #[xml(text, list)]
        values: Vec<xml::QName>,
    }
    let code = Code {
        value: xml::QName::new(SOAP, "Receiver").unwrap(),
    };
    let encoder = xml::Encoder::new().root_prefix(SOAP, "s").unwrap();
    let bytes = encoder.to_vec(&code).unwrap();
    assert_eq!(Code::decode_exact(&bytes).unwrap(), code);
    bench("fault_qname_decode", bytes.len(), || {
        Code::decode_exact(bb(&bytes)).unwrap()
    });
    bench("fault_qname_encode", bytes.len(), || {
        encoder.to_vec(bb(&code)).unwrap()
    });
    for size in [16, 65536] {
        let uri = format!("urn:{}", "a".repeat(size));
        let input = format!("<Types xmlns:p='{uri}'>{}</Types>", "p:T ".repeat(4096));
        let types = Types::decode_exact(input.as_bytes()).unwrap();
        assert_eq!(types.values.len(), 4096);
        let first = types.values[0].name().namespace;
        assert!(
            types
                .values
                .iter()
                .all(|v| core::ptr::eq(v.name().namespace, first))
        );
        let encoder = xml::Encoder::new().root_prefix(&uri, "v").unwrap();
        let wire = encoder.to_vec(&types).unwrap();
        assert_eq!(Types::decode_exact(&wire).unwrap(), types);
        bench(&format!("qname_list_decode_{size}"), input.len(), || {
            Types::decode_exact(bb(input.as_bytes())).unwrap()
        });
        bench(&format!("qname_list_encode_{size}"), wire.len(), || {
            encoder.to_vec(bb(&types)).unwrap()
        });
    }
}

/// Keep the payload and selector spelling fixed across lexical and expanded dispatch.
fn schema_types() {
    #[xml(xsi_type)]
    #[derive(Debug, PartialEq)]
    enum Item {
        #[xml(ns=SOAP)]
        Camera(u16),
        #[xml(ns=DEVICE,name="Camera")]
        Device(u16),
        #[xml(other)]
        Other(xml::QName),
    }
    #[xml(name="Item",tag=(xml::XSI,"type"),attribute)]
    #[derive(Debug, PartialEq)]
    enum Lexical {
        #[xml(name = "d:Camera")]
        Device(u16),
    }
    let encoder = xml::Encoder::new()
        .root_prefix(xml::XSI, "i")
        .unwrap()
        .root_prefix(DEVICE, "d")
        .unwrap();
    let value = Item::Device(42);
    let wire = encoder.to_vec(&value).unwrap();
    assert_eq!(Item::decode_exact(&wire).unwrap(), value);
    assert_eq!(Lexical::decode_exact(&wire).unwrap(), Lexical::Device(42));
    assert_eq!(encoder.to_vec(&Lexical::Device(42)).unwrap(), wire);
    bench("xsi_lexical_decode", wire.len(), || {
        Lexical::decode_exact(bb(&wire)).unwrap()
    });
    bench("xsi_lexical_encode", wire.len(), || {
        encoder.to_vec(bb(&Lexical::Device(42))).unwrap()
    });
    bench("xsi_type_decode", wire.len(), || {
        Item::decode_exact(bb(&wire)).unwrap()
    });
    bench("xsi_type_encode", wire.len(), || {
        encoder.to_vec(bb(&value)).unwrap()
    });
    let generated = value.to_bytes().unwrap();
    assert_eq!(Item::decode_exact(&generated).unwrap(), value);
    bench("xsi_type_generated", generated.len(), || {
        bb(&value).to_bytes().unwrap()
    });
    let escaped = format!(
        "<Item xmlns:i='{}' xmlns:d='{DEVICE}' i:type='d:Cam&#101;ra'>42</Item>",
        xml::XSI
    );
    assert_eq!(Item::decode_exact(escaped.as_bytes()).unwrap(), value);
    bench("xsi_type_escaped", escaped.len(), || {
        Item::decode_exact(bb(escaped.as_bytes())).unwrap()
    });
    let invalid = format!("<Item xmlns:i='{}' i:type='missing:Camera'/>", xml::XSI);
    assert_eq!(
        Item::decode_exact(invalid.as_bytes()),
        Err(xml::DecodeError::Value(xml::ValueError::UnboundPrefix))
    );
    bench("xsi_type_unbound", invalid.len(), || {
        Item::decode_exact(bb(invalid.as_bytes())).unwrap_err()
    });
    let unknown = format!(
        "<Item xmlns:i='{}' i:type='d:Camera' xmlns:d='urn:other'/>",
        xml::XSI
    );
    assert_eq!(
        Item::decode_exact(unknown.as_bytes()).unwrap(),
        Item::Other(xml::QName::new("urn:other", "Camera").unwrap())
    );
    bench("xsi_type_other", unknown.len(), || {
        Item::decode_exact(bb(unknown.as_bytes())).unwrap()
    });
}

/// Decode external spellings and re-encode the modeled fields with selected prefixes.
fn service_messages() {
    use telemetry::{Envelope as Message, FAULT, REPORT, SERVICE};
    let encoder = xml::Encoder::new()
        .root_prefix(telemetry::SOAP, "s")
        .unwrap()
        .root_prefix(xml::XSI, "i")
        .unwrap()
        .root_prefix(SERVICE, "t")
        .unwrap();
    let message = Message::decode_exact(REPORT).unwrap();
    let wire = encoder.to_vec(&message).unwrap();
    assert_eq!(Message::decode_exact(&wire).unwrap(), message);
    bench("report_decode", REPORT.len(), || {
        Message::decode_exact(bb(REPORT)).unwrap()
    });
    bench("report_encode", wire.len(), || {
        encoder.to_vec(bb(&message)).unwrap()
    });
    let archive = Message::decoder()
        .extensions(xml::ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Preserved)
        .build()
        .unwrap();
    let saved = archive.capture_exact(REPORT).unwrap();
    assert_eq!(saved.extensions().len(), 2);
    assert_eq!(
        Message::decode_exact(&saved.to_bytes().unwrap()).unwrap(),
        message
    );
    bench("report_capture", REPORT.len(), || {
        archive.capture_exact(bb(REPORT)).unwrap()
    });
    bench("report_replay", REPORT.len(), || {
        bb(&saved).to_bytes().unwrap()
    });
    let pair = [REPORT, FAULT].concat();
    let receive = || {
        let mut stream = Decoder::default().stream();
        let mut count = 0;
        for chunk in bb(&pair).chunks(37) {
            stream.receive(chunk).unwrap();
            while let Some(value) = stream.next_owned::<Message>().unwrap() {
                bb(value);
                count += 1;
            }
        }
        stream.finish().unwrap();
        count
    };
    assert_eq!(receive(), 2);
    bench("report_fault_stream37", pair.len(), receive);
}

/// Model a transport that writes into the supplied slice. Keep the write
/// observable even when the copied path immediately forwards the bytes.
fn read_chunk(input: &mut &[u8], dst: &mut [u8]) -> usize {
    use std::io::Read;
    input.read(bb(dst)).unwrap()
}

fn receive_buffers() {
    let input = [telemetry::REPORT, telemetry::FAULT].concat().repeat(32);
    // Isolate ingestion of one large batch from framing and model allocation.
    let mut scratch = [0u8; 8192];
    for direct in [false, true] {
        let mut ingest = || {
            let mut stream = Decoder::default().stream();
            let mut source = bb(input.as_slice());
            while !source.is_empty() {
                if direct {
                    let mut slot = stream.receive_buffer(scratch.len()).unwrap();
                    let n = read_chunk(&mut source, &mut slot);
                    slot.commit(n).unwrap();
                } else {
                    let n = read_chunk(&mut source, &mut scratch);
                    stream.receive(&scratch[..n]).unwrap();
                }
            }
            stream
        };
        assert_eq!(ingest().remaining(), input);
        let mode = if direct { "direct" } else { "copy" };
        bench(&format!("ingest_{mode}_8192"), input.len(), ingest);
    }
    for size in [37, 8192] {
        let mut scratch = vec![0; size];
        for direct in [false, true] {
            let mut run = || {
                let mut stream = Decoder::default().stream();
                let mut source = bb(input.as_slice());
                let mut count = 0;
                loop {
                    if direct {
                        let mut slot = stream.receive_buffer(size).unwrap();
                        let n = read_chunk(&mut source, &mut slot);
                        if n == 0 {
                            break;
                        }
                        slot.commit(n).unwrap();
                    } else {
                        let n = read_chunk(&mut source, &mut scratch);
                        if n == 0 {
                            break;
                        }
                        stream.receive(&scratch[..n]).unwrap();
                    }
                    while let Some(value) = stream.next_owned::<telemetry::Envelope>().unwrap() {
                        bb(value);
                        count += 1;
                    }
                }
                stream.finish().unwrap();
                count
            };
            assert_eq!(run(), 64);
            let mode = if direct { "direct" } else { "copy" };
            bench(&format!("read_{mode}_{size}"), input.len(), run);
        }
    }
}

/// Exercise framing across transport reads, including a candidate delimiter
/// at every byte. Keep the same stream alive for the small-message case.
fn stream_spans() {
    #[xml(read_only)]
    struct Text(String);

    #[xml(read_only)]
    struct Batch {
        #[xml(name = "Sample")]
        samples: Vec<Sample>,
    }
    #[xml(read_only)]
    struct Sample {
        #[xml(attribute)]
        id: u32,

        #[xml(text)]
        value: String,
    }

    for (density, body) in [
        ("plain", "abcd0123456789 ".repeat(4096)),
        ("dense", ">".repeat(61_440)),
        ("embedded", "<v>23.7</v> ".repeat(5120)),
        ("alternating", ">x".repeat(30_720)),
        ("near", ">-x>]x>?x>xx".repeat(5120)),
    ] {
        for (kind, source) in [
            ("attr", format!("<Text note='{body}'>ok</Text>")),
            ("comment", format!("<Text><!--{body}-->ok</Text>")),
            ("cdata", format!("<Text><![CDATA[{body}]]></Text>")),
            ("pi", format!("<Text><?meta {body}?>ok</Text>")),
        ] {
            // Raw markup is illegal in attributes. Only the original controls
            // exercise the separate quoted-value scanner.
            if kind == "attr" && !matches!(density, "plain" | "dense") {
                continue;
            }
            let input = source.as_bytes();
            let run = || {
                let mut stream = Decoder::default().stream();
                for chunk in bb(input).chunks(1460) {
                    stream.receive(chunk).unwrap();
                    if let Some(value) = stream.next_owned::<Text>().unwrap() {
                        return value.0;
                    }
                }
                panic!("missing frame")
            };
            assert_eq!(run(), if kind == "cdata" { body.as_str() } else { "ok" });
            bench(&format!("stream_{kind}_{density}"), input.len(), run);
        }
    }

    // Many short sections followed by more input expose unnecessary lookahead.
    let sample = r#"<Sample id="17"><!--ok--><?unit m?><![CDATA[3.5]]></Sample>"#;
    let wire = format!("<Batch>{}</Batch>", sample.repeat(1024));
    let read = || {
        let mut stream = Decoder::default().stream();
        stream.receive(bb(wire.as_bytes())).unwrap();
        stream.next_owned::<Batch>().unwrap().unwrap().samples
    };
    let rows = read();
    assert_eq!(rows.len(), 1024);
    assert!(rows.iter().all(|s| s.id == 17 && s.value == "3.5"));
    bench("stream_short_sections", wire.len(), read);

    let mut stream = Decoder::default().stream();
    let input = b"<Text>ok</Text>";
    let mut run = || {
        stream.receive(bb(input)).unwrap();
        stream.next_owned::<Text>().unwrap().unwrap().0
    };
    assert_eq!(run(), "ok");
    bench("stream_small", input.len(), run);
}

/// Compare identical input, drain points and output checks. Only the exact
/// path receives the transport lengths. The retry cases first reject a model.
fn stream_dispatch() {
    use telemetry::{Envelope as Message, FAULT, REPORT};

    #[xml(read_only)]
    struct Wrong;

    let pair = [REPORT, FAULT].concat();
    let expected = [
        Message::decode_exact(REPORT).unwrap(),
        Message::decode_exact(FAULT).unwrap(),
    ];
    for size in [37, pair.len()] {
        let measure = |case: &str, next: fn(&mut xml::Stream, usize) -> Option<Message>| {
            let run = || {
                let mut stream = Decoder::default().stream();
                let mut values = Vec::with_capacity(2);
                for chunk in bb(&pair).chunks(size) {
                    stream.receive(chunk).unwrap();
                    while values.len() < 2 {
                        let Some(value) = next(&mut stream, values.len()) else {
                            break;
                        };
                        values.push(value);
                    }
                }
                stream.finish().unwrap();
                values
            };
            assert_eq!(run(), expected);
            bench(&format!("dispatch_{case}_{size}"), pair.len(), run);
        };
        measure("scan", |s, _| s.next_owned().unwrap());
        measure("exact", |s, index| {
            s.next_exact(bb([REPORT.len(), FAULT.len()][index]))
                .unwrap()
        });
        measure("try", |s, _| s.try_next().unwrap());
        measure("peek_next", |s, _| {
            bb(s.peek::<Message>().unwrap()?);
            s.next_owned().unwrap()
        });
        measure("try_retry", |s, _| {
            bb(s.try_next::<Wrong>().transpose()?.err().unwrap());
            s.next_owned().unwrap()
        });
        measure("four_misses", |s, _| {
            for _ in 0..4 {
                bb(s.try_next::<Wrong>().transpose()?.err().unwrap());
            }
            s.next_owned().unwrap()
        });
        measure("peek_miss", |s, _| {
            bb(s.peek::<Message>().unwrap()?);
            bb(s.try_next::<Wrong>().err().unwrap());
            s.next_owned().unwrap()
        });
        measure("peek_retry", |s, _| {
            bb(s.peek::<Wrong>().transpose()?.err().unwrap());
            s.next_owned().unwrap()
        });
    }
}

/// Identical input for whole SOAP decoding, first record and bounded delivery.
fn device_report(n: usize) -> String {
    let device = concat!(
        "<d:Device><d:Manufacturer>Camera</d:Manufacturer><d:Model>Radio</d:Model>",
        "<d:SerialNumber>12345</d:SerialNumber><d:Enabled>true</d:Enabled></d:Device>"
    );
    format!(
        "<s:Envelope xmlns:s='{SOAP}' xmlns:d='{DEVICE}'><s:Body>{}</s:Body></s:Envelope>",
        device.repeat(n)
    )
}

fn record_total<const DIRECT: bool, const FIRST: bool>(bytes: &[u8], size: usize) -> u64 {
    let mut rows = Decoder::default()
        .records::<Device>()
        .under([(SOAP, "Envelope"), (SOAP, "Body")])
        .window_bytes(16 * 1024)
        .build()
        .unwrap();
    let mut sum = 0;
    let mut count = 0;
    for chunk in bytes.chunks(size) {
        if DIRECT {
            let mut buf = rows.receive_buffer(chunk.len()).unwrap();
            buf.copy_from_slice(chunk);
            buf.commit(chunk.len()).unwrap();
        } else {
            rows.receive(chunk).unwrap();
        }
        while let Some(device) = rows.next_owned().unwrap() {
            sum += u64::from(bb(device).serial_number);
            count += 1;
            if FIRST {
                return sum;
            }
        }
    }
    let summary = rows.finish().unwrap();
    assert_eq!((summary.records, summary.bytes), (count, bytes.len()));
    sum
}

fn whole_total(bytes: &[u8]) -> u64 {
    Envelope::decode_exact(bytes)
        .unwrap()
        .body
        .devices
        .into_iter()
        .map(|device| u64::from(bb(device).serial_number))
        .sum()
}

fn records() {
    let wire = device_report(12_000);
    let bytes = wire.as_bytes();
    let expected = 12_000 * 12_345;
    assert_eq!(whole_total(bytes), expected);
    bench("records_whole", bytes.len(), || whole_total(bb(bytes)));
    for size in [37, 8192] {
        assert_eq!(record_total::<false, false>(bytes, size), expected);
        assert_eq!(record_total::<true, false>(bytes, size), expected);
        bench(&format!("records_copy_{size}"), bytes.len(), || {
            record_total::<false, false>(bb(bytes), size)
        });
        bench(&format!("records_direct_{size}"), bytes.len(), || {
            record_total::<true, false>(bb(bytes), size)
        });
    }
    let prefix = &bytes[..512];
    assert_eq!(record_total::<false, true>(prefix, 512), 12_345);
    assert_eq!(record_total::<true, true>(prefix, 512), 12_345);
    bench("records_first_copy", prefix.len(), || {
        record_total::<false, true>(bb(prefix), 512)
    });
    bench("records_first_direct", prefix.len(), || {
        record_total::<true, true>(bb(prefix), 512)
    });
    let small = device_report(32);
    assert_eq!(
        record_total::<false, false>(small.as_bytes(), 1),
        32 * 12_345
    );
    bench("records_bytewise", small.len(), || {
        record_total::<false, false>(bb(small.as_bytes()), 1)
    });

    record_qnames();
}

/// Measure the cost of retaining a value from one inherited declaration.
fn record_qnames() {
    #[xml(ns = DEVICE)]
    struct Code {
        #[xml(attribute)]
        id: u32,

        #[xml(text)]
        kind: xml::QName,
    }
    for width in [16, 16_384] {
        let uri = "u".repeat(width);
        let input = format!(
            "<Codes xmlns:d='{DEVICE}' xmlns:t='{uri}'>{}\n</Codes>",
            "\n  <d:Code id='7'>t:Offline</d:Code>".repeat(1024)
        );
        let read = |wire: &[u8], check: bool| {
            let mut rows = Decoder::default()
                .records::<Code>()
                .under(["Codes"])
                .window_bytes(32 * 1024)
                .build()
                .unwrap();
            let mut sum = 0;
            for chunk in wire.chunks(8192) {
                rows.receive(chunk).unwrap();
                while let Some(code) = rows.next_owned().unwrap() {
                    if check {
                        assert_eq!(code.kind.name(), xml::Name::new(&uri, "Offline"));
                    }
                    sum += code.id;
                    bb(code.kind);
                }
            }
            (sum, rows.finish().unwrap().records)
        };
        assert_eq!(read(input.as_bytes(), true), (7 * 1024, 1024));
        bench(&format!("records_qname_{width}"), input.len(), || {
            read(bb(input.as_bytes()), false)
        });
    }
}

/// Return delivered bytes without accumulating them at the sink.
fn write_records<const FIRST: bool>(
    encoder: &xml::Encoder,
    report: &Envelope,
    threshold: usize,
    mut drain: impl FnMut(&[u8]),
) -> usize {
    let mut rows = encoder
        .records::<Device>()
        .under([(SOAP, "Envelope"), (SOAP, "Body")])
        .window_bytes(16 * 1024)
        .build()
        .unwrap();
    let mut out = Vec::new();
    for device in &report.body.devices {
        rows.encode_into(device, &mut out).unwrap();
        if FIRST {
            drain(&out);
            return rows.bytes();
        }
        if out.len() >= threshold {
            drain(&out);
            out.clear();
        }
    }
    rows.finish_into(&mut out).unwrap();
    drain(&out);
    rows.bytes()
}

fn discard(bytes: &[u8]) {
    bb(bytes);
}

fn record_encoding() {
    let report = Envelope::decode_exact(device_report(12_000).as_bytes()).unwrap();
    for indent in [0, 2] {
        let encoder = xml::Encoder::new()
            .root_prefix(SOAP, "s")
            .unwrap()
            .root_prefix(DEVICE, "d")
            .unwrap()
            .indent(indent);
        let expected = encoder.to_vec(&report).unwrap();
        let first = write_records::<true>(&encoder, &report, 1, |part| {
            assert!(expected.starts_with(part));
        });
        bench(&format!("write_records_first_{indent}"), first, || {
            write_records::<true>(&encoder, bb(&report), 1, discard)
        });
        bench(
            &format!("write_records_whole_{indent}"),
            expected.len(),
            || encoder.to_vec(bb(&report)).unwrap(),
        );
        for threshold in [1, 65536] {
            let mut wire = Vec::new();
            let size = write_records::<false>(&encoder, &report, threshold, |part| {
                wire.extend_from_slice(part);
            });
            assert_eq!(wire, expected);
            assert_eq!(size, expected.len());
            bench(
                &format!("write_records_drain_{threshold}_{indent}"),
                size,
                || write_records::<false>(&encoder, bb(&report), threshold, discard),
            );
        }
    }
}

/// Compare the same numeric attribute and child values with and without field settings.
fn boolean_fields() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Batch<T> {
        row: Vec<T>,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Plain {
        #[xml(attribute)]
        ready: bool,

        active: bool,
    }
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Mapped {
        #[xml(attribute,boolean=xml::Boolean::Numeric)]
        ready: bool,

        #[xml(boolean=xml::Boolean::NonZero)]
        active: bool,
    }
    let plain = Batch {
        row: (0..1024)
            .map(|i| Plain {
                ready: i % 2 == 0,
                active: i % 3 == 0,
            })
            .collect(),
    };
    let mapped = Batch {
        row: plain
            .row
            .iter()
            .map(|v| Mapped {
                ready: v.ready,
                active: v.active,
            })
            .collect(),
    };
    let numeric = xml::Encoder::new().numeric_booleans(true);
    let bytes = numeric.to_vec(&plain).unwrap();
    assert_eq!(mapped.to_bytes().unwrap(), bytes);
    assert_eq!(Batch::<Plain>::decode_exact(&bytes).unwrap(), plain);
    assert_eq!(Batch::<Mapped>::decode_exact(&bytes).unwrap(), mapped);
    bench("bool_default_encode", bytes.len(), || {
        numeric.to_vec(bb(&plain)).unwrap()
    });
    let encoder = xml::Encoder::new();
    bench("bool_field_encode", bytes.len(), || {
        encoder.to_vec(bb(&mapped)).unwrap()
    });
    bench("bool_default_decode", bytes.len(), || {
        Batch::<Plain>::decode_exact(bb(&bytes)).unwrap()
    });
    bench("bool_field_decode", bytes.len(), || {
        Batch::<Mapped>::decode_exact(bb(&bytes)).unwrap()
    });
    let signed = String::from_utf8(bytes)
        .unwrap()
        .replace(">1<", ">-002<")
        .replace(">0<", ">+000<");
    assert_eq!(
        Batch::<Mapped>::decode_exact(signed.as_bytes()).unwrap(),
        mapped
    );
    bench("bool_signed_decode", signed.len(), || {
        Batch::<Mapped>::decode_exact(bb(signed.as_bytes())).unwrap()
    });
}
