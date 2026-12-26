//! Independent wire fixtures shared with the runnable example and benchmarks.
#![cfg(feature = "derive")]
#[path = "../examples/telemetry/mod.rs"]
mod telemetry;
use telemetry::{Envelope, FAULT, REPORT, Reading, Reply, SERVICE, SOAP};
use xml::{Decoder, Encoder, ExtensionPolicy, Fidelity, Name, Nullable};

#[test]
fn typed_report_and_archive_agree() {
    let archive = Envelope::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Exact)
        .capture_exact(REPORT)
        .unwrap();
    assert_eq!(archive.as_bytes().unwrap(), REPORT);
    assert_eq!(archive.extensions().len(), 2);
    let Reply::Report { sequence, reading } = &archive.body else {
        panic!()
    };
    assert_eq!(*sequence, 42);
    assert_eq!(reading.len(), 4);
    assert_eq!(
        reading[0],
        Reading::Temperature {
            sensor: "roof & east".into(),
            milli_celsius: -3250,
            calibration: Some(Nullable::Nil)
        }
    );
    assert_eq!(
        reading[1],
        Reading::Spectrum {
            sensor: "rf-02".into(),
            bins: vec![-80, -72, -101, -96],
            samples: vec![0, 1, 2, 255]
        }
    );
    let Reading::Vendor(name) = &reading[2] else {
        panic!()
    };
    assert_eq!(name.name(), Name::new("urn:vendor:2026", "Temperature"));
    assert_eq!(
        reading[3],
        Reading::Temperature {
            sensor: "rack-1".into(),
            milli_celsius: 22400,
            calibration: Some(Nullable::Value("rev<2>".into()))
        }
    );
    assert!(
        Envelope::decoder()
            .extensions(ExtensionPolicy::Deny)
            .decode_exact(REPORT)
            .is_err()
    );
    let saved = Envelope::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .fidelity(Fidelity::Preserved)
        .capture_exact(REPORT)
        .unwrap()
        .to_bytes()
        .unwrap();
    let replay = Envelope::decoder()
        .extensions(ExtensionPolicy::Preserve)
        .capture_exact(&saved)
        .unwrap();
    assert_eq!(replay.extensions().len(), 2);
    assert_eq!(*replay, *archive);
    for (original, restored) in archive.extensions().iter().zip(replay.extensions()) {
        assert_eq!(original.name(), restored.name());
        assert_eq!(original.kind, restored.kind);
        assert_eq!(original.raw, restored.raw);
        assert_eq!(original.position, restored.position);
        assert!(
            original
                .owner
                .iter()
                .zip(&*restored.owner)
                .all(|(a, b)| a.position == b.position && a.tag.name() == b.tag.name())
        );
        assert_eq!(original.owner.len(), restored.owner.len());
    }
    let raw = replay
        .extensions()
        .iter()
        .find(|e| e.name() == Name::new("urn:vendor:2026", "Raw"))
        .unwrap();
    assert_eq!(raw.owner.last().unwrap().position, 2);
    let detached = raw.element_xml().unwrap();
    let document = xml::Document::parse(detached.as_bytes()).unwrap();
    assert_eq!(document.root().name(), raw.name());
    assert_eq!(document.root().text().unwrap(), "測定器 📡");
}

#[test]
fn fault_codes_survive_prefix_changes() {
    let fault = Envelope::decode_exact(FAULT).unwrap();
    let Reply::Fault { code, reason } = &fault.body else {
        panic!()
    };
    assert_eq!(code.value.name(), Name::new(SOAP, "Sender"));
    assert_eq!(
        code.subcode.as_ref().unwrap().value.name(),
        Name::new(SERVICE, "UnknownSensor")
    );
    assert_eq!(reason.text.len(), 2);
    assert_eq!(reason.text[1].lang, "fr");
    assert_eq!(reason.text[1].message, "Capteur inconnu A & B");
    let wire = Encoder::new()
        .root_prefix(SOAP, "env")
        .unwrap()
        .root_prefix(SERVICE, "svc")
        .unwrap()
        .to_xml(&fault)
        .unwrap();
    assert!(wire.contains(">svc:UnknownSensor<"));
    assert_eq!(Envelope::decode_exact(wire.as_bytes()).unwrap(), fault);
}

#[test]
fn closed_driver_rejects_unmodeled_headers_and_foreign_reply_names() {
    let fault = std::str::from_utf8(FAULT).unwrap();
    let header = format!(
        r#"<s:Header><v:Trace xmlns:v="{SERVICE}" s:mustUnderstand="true">7</v:Trace></s:Header>"#
    );
    let with_header = fault.replace("<s:Body>", &format!("{header}<s:Body>"));
    let closed = Envelope::decoder()
        .extensions(ExtensionPolicy::Deny)
        .build()
        .unwrap();
    let expected = closed.decode_exact(FAULT).unwrap();
    assert_eq!(
        Envelope::decode_exact(with_header.as_bytes()).unwrap(),
        expected
    );
    let err = closed.decode_exact(with_header.as_bytes()).unwrap_err();
    assert_eq!(err.unknown_name(with_header.as_bytes()), Some("s:Header"));

    // Change only the variant name. Code, Reason and the QName remain in scope.
    let foreign = fault
        .replace("<s:Fault>", r#"<v:Fault xmlns:v="urn:other">"#)
        .replace("</s:Fault>", "</v:Fault>");
    assert!(closed.decode_exact(foreign.as_bytes()).is_err());
}

#[test]
fn fault_and_success_cannot_share_the_single_reply_wrapper() {
    let fault = std::str::from_utf8(FAULT).unwrap();
    let report = format!(r#"<Report xmlns="{SERVICE}" sequence="7"/>"#);
    for mixed in [
        fault.replace("<s:Fault>", &format!("{report}<s:Fault>")),
        fault.replace("</s:Fault>", &format!("</s:Fault>{report}")),
    ] {
        assert!(Envelope::decode_exact(mixed.as_bytes()).is_err(), "{mixed}");
    }
}

#[test]
fn every_split_of_two_frames_preserves_message_boundaries() {
    let input = [REPORT, FAULT].concat();
    let expected = [
        Envelope::decode_exact(REPORT).unwrap(),
        Envelope::decode_exact(FAULT).unwrap(),
    ];
    for direct in [false, true] {
        for split in 0..=input.len() {
            let mut stream = Decoder::default().stream();
            let mut messages = Vec::new();
            for chunk in [&input[..split], &input[split..]] {
                if direct {
                    let mut dst = stream.receive_buffer(input.len()).unwrap();
                    dst.fill(0xff);
                    dst[..chunk.len()].copy_from_slice(chunk);
                    dst.commit(chunk.len()).unwrap();
                } else {
                    stream.receive(chunk).unwrap();
                }
                while let Some(value) = stream.next_owned::<Envelope>().unwrap() {
                    messages.push(value);
                }
            }
            stream.finish().unwrap();
            assert_eq!(messages, expected, "split {split}, direct {direct}");
        }
    }
}

#[test]
fn bad_known_readings_fail_even_with_an_open_choice() {
    let source = std::str::from_utf8(REPORT).unwrap();
    for input in [
        source.replace("AAEC", "AA!C"),
        source.replace("-101", "-32769"),
        source.replace("t:Spectrum", "unbound:Spectrum"),
        source.replace("i:nil=\"true\"/>", "i:nil=\"true\">invalid</Calibration>"),
        source.replace("00042", "-1"),
    ] {
        assert!(Envelope::decode_exact(input.as_bytes()).is_err(), "{input}");
    }
}

#[test]
fn exact_report_and_dispatched_fault_share_one_buffer_at_every_split() {
    let pair = [REPORT, FAULT].concat();
    let report = Envelope::decode_exact(REPORT).unwrap();
    let fault = Envelope::decode_exact(FAULT).unwrap();
    for split in 0..=pair.len() {
        let mut stream = Decoder::default().stream();
        stream.receive(&pair[..split]).unwrap();
        if split < REPORT.len() {
            assert!(
                stream
                    .next_exact::<Envelope>(REPORT.len())
                    .unwrap()
                    .is_none()
            );
            stream.receive(&pair[split..]).unwrap();
        }
        assert_eq!(
            stream
                .next_exact::<Envelope>(REPORT.len())
                .unwrap()
                .unwrap(),
            report
        );
        if split >= REPORT.len() {
            if split < pair.trim_ascii_end().len() {
                assert!(stream.try_next::<Envelope>().unwrap().is_none());
            }
            stream.receive(&pair[split..]).unwrap();
        }
        assert_eq!(stream.try_next::<Envelope>().unwrap().unwrap(), fault);

        // Only the transport-sized report consumes its trailing newline.
        assert_eq!(stream.remaining(), b"\n");
        stream.finish().unwrap();
    }
}

#[test]
fn incremental_soap_preserves_scopes_at_every_split() {
    let Reply::Report { sequence, reading } = Envelope::decode_exact(REPORT).unwrap().body else {
        panic!()
    };
    let build = || {
        Decoder::default()
            .records::<Reading>()
            .under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])
            .build()
            .unwrap()
    };
    for split in 0..=REPORT.len() {
        let mut stream = build();
        let mut seen = Vec::new();
        for chunk in [&REPORT[..split], &REPORT[split..]] {
            stream.receive(chunk).unwrap();
            while let Some(row) = stream.next_owned().unwrap() {
                seen.push(row);
            }
        }
        let summary = stream.finish().unwrap();
        assert_eq!(seen, reading, "split {split}");
        assert_eq!(summary.records, 4);
        assert_eq!(summary.bytes, REPORT.len());
        assert_eq!(summary.attribute::<u64>("sequence"), Ok(sequence));
        assert_eq!(
            summary.attribute::<&str>(("urn:vendor:2026", "site")),
            Ok("north")
        );
    }
    let mut stream = build();
    stream.receive(FAULT).unwrap();
    assert_eq!(stream.finish().unwrap_err(), xml::DecodeError::Missing);
}

#[test]
fn incremental_encoding_matches_the_soap_document_with_rotating_buffers() {
    let document = Envelope::decode_exact(REPORT).unwrap();
    let Reply::Report { sequence, reading } = &document.body else {
        panic!()
    };
    for encoder in [
        Encoder::new(),
        Encoder::new()
            .declaration(true)
            .indent(2)
            .expand_empty(true)
            .root_prefix(SOAP, "s")
            .unwrap()
            .root_prefix(SERVICE, "t")
            .unwrap()
            .prefix(xml::XSI, "i")
            .unwrap(),
    ] {
        let expected = encoder.to_vec(&document).unwrap();
        let mut rows = encoder
            .records::<Reading>()
            .under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])
            .build()
            .unwrap();
        rows.attribute("sequence", sequence).unwrap();
        let mut assembled = Vec::new();
        for (i, row) in reading.iter().enumerate() {
            let mut out = vec![0xff; i + 1];
            rows.encode_into(row, &mut out).unwrap();
            assert!(out[..=i].iter().all(|b| *b == 0xff));
            assembled.extend_from_slice(&out[i + 1..]);
            assert!(expected.starts_with(&assembled));
            assert_eq!((rows.bytes(), rows.records()), (assembled.len(), i + 1));
        }
        rows.finish_into(&mut assembled).unwrap();
        assert_eq!(assembled, expected);
        assert_eq!(rows.bytes(), assembled.len());
        assert_eq!(Envelope::decode_exact(&assembled).unwrap(), document);
        let mut stream = Decoder::default()
            .records::<Reading>()
            .under([(SOAP, "Envelope"), (SOAP, "Body"), (SERVICE, "Report")])
            .build()
            .unwrap();
        let mut seen = Vec::new();
        for byte in assembled.chunks(1) {
            stream.receive(byte).unwrap();
            while let Some(row) = stream.next_owned().unwrap() {
                seen.push(row);
            }
        }
        assert_eq!(&seen, reading);
        assert_eq!(
            stream
                .finish()
                .unwrap()
                .attribute::<u64>("sequence")
                .unwrap(),
            *sequence
        );
    }
}
