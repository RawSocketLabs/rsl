//! Public compression and pointer contracts against complete DNS wire layouts.
use dns::{
    CompressionPointer, CompressionPolicy as Policy, DnsError, Header, Label, Message, Name,
    NameSlot, QClass, QType, Question, RData, Record, RecordSection, Soa, State, WireLen,
};

fn header() -> Header {
    Header::builder().id(7).state(State::new()).build().unwrap()
}

fn question(name: Name) -> Question {
    Question::builder()
        .name(name)
        .qtype(QType::A)
        .build()
        .unwrap()
}

fn literal(bytes: &[u8], policy: Policy) -> Label {
    Label::builder()
        .literal(bytes)
        .compression_policy(policy)
        .build()
        .unwrap()
}

fn pointer(offset: usize) -> CompressionPointer {
    CompressionPointer::builder(offset).build().unwrap()
}

fn message(names: impl IntoIterator<Item = Name>) -> Message {
    Message::builder()
        .header(header())
        .questions(names.into_iter().map(question).collect())
        .build()
        .unwrap()
}

#[test]
fn message_name_and_label_permissions_combine_in_both_directions() {
    let policies = [Policy::Allow, Policy::LiteralOnly, Policy::Never];
    for parent in policies {
        for first in policies {
            for middle in policies {
                for last in policies {
                    let make = |name, label| {
                        Name::builder()
                            .compression_policy(name)
                            .label(literal(b"x", label))
                            .build()
                            .unwrap()
                    };
                    let mut msg = message([make(first, Policy::Allow), make(middle, last)]);
                    msg.compression = parent;
                    let wire = msg.to_compressed_bytes().unwrap();
                    let uses_pointer = parent == Policy::Allow
                        && first != Policy::Never
                        && middle == Policy::Allow
                        && last == Policy::Allow;
                    let expected: &[u8] = if uses_pointer {
                        &[0xc0, 12]
                    } else {
                        &[1, b'x', 0]
                    };
                    assert_eq!(
                        &wire[19..19 + expected.len()],
                        expected,
                        "{parent:?}/{first:?}/{middle:?}/{last:?}"
                    );
                    assert_eq!(
                        Message::decode_exact(&wire).unwrap().questions,
                        msg.questions
                    );
                }
            }
        }
    }
}

#[test]
fn protected_interior_label_limits_the_whole_suffix() {
    let name = |middle| {
        Name::builder()
            .label(Label::literal("x"))
            .label(literal(b"b", middle))
            .label(Label::literal("c"))
            .build()
            .unwrap()
    };
    for (first, second) in [
        (Policy::Never, Policy::Allow),
        (Policy::Allow, Policy::LiteralOnly),
    ] {
        let wire = message([name(first), name(second)])
            .to_compressed_bytes()
            .unwrap();
        assert_eq!(&wire[23..29], &[1, b'x', 1, b'b', 0xc0, 16]);
    }
}

#[test]
fn checked_targets_require_the_same_prior_suffix_after_edits() {
    let request = || {
        Name::builder()
            .pointer(pointer(12))
            .build_as_specified()
            .unwrap()
    };
    let mut msg = Message::builder()
        .header(header())
        .questions(vec![question("a.example".parse().unwrap())])
        .encoded_question(request(), QType::A, QClass::Internet)
        .build()
        .unwrap();
    assert_eq!(msg.questions[0].name, msg.questions[1].name);
    assert_eq!(&msg.to_compressed_bytes().unwrap()[27..29], &[0xc0, 12]);
    assert_eq!(&msg.to_bytes().unwrap()[27..30], &[1, b'a', 7]);
    let standalone = Name::builder().pointer(pointer(12)).build_in(&msg).unwrap();
    assert_eq!(standalone, msg.questions[0].name);
    msg.questions[0].name = "b.example".parse().unwrap();
    assert!(matches!(
        msg.validate(),
        Err(DnsError::PointerTarget { .. })
    ));
    assert!(msg.to_compressed_bytes().is_err());
    assert!(msg.to_bytes().is_err());
    assert!(bnb::BitEncode::bit_encode(&msg, &mut bnb::BitWriter::new()).is_err());
}

#[test]
fn structural_build_keeps_conflicts_and_checked_output_reports_them() {
    let base = || {
        Message::builder()
            .header(header())
            .questions(vec![question("x".parse().unwrap()), question(Name::root())])
    };
    let bind = || {
        base()
            .pointer_name(NameSlot::Question(1), Name::builder().pointer(pointer(12)))
            .unwrap()
    };
    bind().build().unwrap();
    let structural = bind().never_compress().build_as_specified().unwrap();
    assert!(matches!(
        structural.validate(),
        Err(DnsError::PointerForbidden {
            policy: Policy::Never,
            slot: Some(NameSlot::Question(1)),
            ..
        })
    ));
    assert!(structural.to_compressed_bytes().is_err());

    let blocked = Name::builder()
        .label(literal(b"x", Policy::Never))
        .build()
        .unwrap();
    let request = Name::builder()
        .pointer(pointer(12))
        .build_as_specified()
        .unwrap();
    let result = Message::builder()
        .header(header())
        .questions(vec![question(blocked)])
        .encoded_question(request, QType::A, QClass::Internet)
        .build();
    assert!(matches!(result, Err(DnsError::PointerTarget { .. })));
    let label = Label::builder()
        .literal_only()
        .pointer(pointer(12))
        .build_as_specified()
        .unwrap();
    assert!(matches!(
        label.validate(),
        Err(DnsError::PointerForbidden { .. })
    ));
}

#[test]
fn target_must_be_a_label_boundary_and_the_expansion_must_fit() {
    let context = message(["example".parse().unwrap()]);
    for offset in [0, 13, 24, 0x3fff] {
        assert!(matches!(
            Name::builder().pointer(pointer(offset)).build_in(&context),
            Err(DnsError::PointerTarget { .. })
        ));
    }
    assert!(
        Name::builder()
            .pointer(pointer(20))
            .build_in(&context)
            .unwrap()
            .is_root()
    );
    let label = Label::literal(vec![0xff; 63]);
    let oversized = Name::builder()
        .label(label.clone())
        .label(label.clone())
        .label(label)
        .label(Label::literal(vec![b'a'; 58]))
        .pointer(pointer(12));
    assert!(matches!(
        oversized.build_in(&context),
        Err(DnsError::NotRepresentable(_))
    ));
}

#[test]
fn explicit_rdata_pointer_uses_the_record_owner_and_sizes_each_output() {
    let build = |rdlength| {
        let mut record = Record::builder_for("example", RData::Cname(Name::root()))
            .build()
            .unwrap();
        record.rdlength = rdlength;
        Message::builder()
            .header(header())
            .answers(vec![record])
            .pointer_name(
                NameSlot::Rdata {
                    section: RecordSection::Answer,
                    record: 0,
                    name: 0,
                },
                Name::builder().pointer(pointer(12)),
            )
            .unwrap()
            .build()
    };
    let msg = build(WireLen::set(2)).unwrap();
    let compressed = msg.to_compressed_bytes().unwrap();
    assert_eq!(&compressed[29..], &[0, 2, 0xc0, 12]);
    let plain = msg.to_bytes().unwrap();
    assert_eq!(
        &plain[29..],
        &[0, 9, 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0]
    );
    assert!(matches!(
        build(WireLen::set(9)),
        Err(DnsError::LengthMismatch {
            field: "rdlength",
            ..
        })
    ));
}

#[test]
fn second_soa_name_can_reference_the_first_in_the_same_record() {
    let soa = Soa::builder()
        .mname_str("ns")
        .unwrap()
        .rname(Name::root())
        .serial(1)
        .refresh(2)
        .retry(3)
        .expire(4)
        .minimum(5)
        .build()
        .unwrap();
    let rr = Record::builder_for(".", RData::Soa(soa)).build().unwrap();
    let msg = Message::builder()
        .header(header())
        .authorities(vec![rr])
        .pointer_name(
            NameSlot::Rdata {
                section: RecordSection::Authority,
                record: 0,
                name: 1,
            },
            Name::builder().pointer(pointer(23)),
        )
        .unwrap()
        .build()
        .unwrap();
    let wire = msg.to_compressed_bytes().unwrap();
    assert_eq!(&wire[21..29], &[0, 26, 2, b'n', b's', 0, 0xc0, 23]);
    let RData::Soa(soa) = &msg.authorities[0].data else {
        panic!("expected SOA")
    };
    assert_eq!(soa.mname, soa.rname);
}

#[test]
fn mixed_observed_and_requested_soa_pointers_have_layout_specific_lengths() {
    let base = message(["a".parse().unwrap()]);
    let name = Name::builder()
        .pointer(pointer(12))
        .build_in(&base)
        .unwrap();
    let soa = Soa::builder()
        .mname(name.clone())
        .rname(Name::root())
        .serial(0)
        .refresh(0)
        .retry(0)
        .expire(0)
        .minimum(0)
        .build()
        .unwrap();
    let mut original = base.clone();
    original
        .answers
        .push(Record::builder_for(".", RData::Soa(soa)).build().unwrap());
    let mut decoded = Message::decode_exact(&original.to_compressed_bytes().unwrap()).unwrap();
    let RData::Soa(soa) = &mut decoded.answers[0].data else {
        panic!("expected SOA")
    };
    soa.rname = name;
    // MNAME is now expanded (3 bytes), RNAME has a requested pointer (2), then five u32s.
    decoded.answers[0].rdlength = WireLen::set(25);
    decoded.validate().unwrap();
    assert_eq!(&decoded.to_compressed_bytes().unwrap()[28..30], &[0, 25]);
    assert_eq!(&decoded.to_bytes().unwrap()[28..30], &[0, 26]);
}

#[test]
fn suffix_keys_preserve_binary_labels_and_exact_boundaries() {
    let raw = Name::from(vec![b"a.b".to_vec(), vec![0, 0xc0, 0xff]]);
    let split = Name::from(vec![b"a".to_vec(), b"b".to_vec(), vec![0, 0xc0, 0xff]]);
    let msg = message([raw.clone(), split, raw]);
    let wire = msg.to_compressed_bytes().unwrap();

    // The split spelling shares only the binary label at byte 16.
    assert_eq!(&wire[25..31], &[1, b'a', 1, b'b', 0xc0, 16]);
    assert_eq!(&wire[35..37], &[0xc0, 12]);
    assert_eq!(
        Message::decode_exact(&wire).unwrap().questions,
        msg.questions
    );
}

#[test]
fn streaming_records_share_prior_and_staged_suffixes() {
    use bnb::{BitEncode, BitWriter, Sink};
    use dns::CompressionDict;

    let owner = "www.example";
    let context = message(["example".parse().unwrap()]);
    let record = Record::builder_for(owner, RData::Ns(Name::root()))
        .build()
        .unwrap();

    // The question occupies nine name bytes and four fixed bytes after the header.
    let msg = Message::builder()
        .header(header())
        .questions(context.questions)
        .answers(vec![record])
        .pointer_name(
            NameSlot::Rdata {
                section: RecordSection::Answer,
                record: 0,
                name: 0,
            },
            Name::builder().pointer(pointer(25)),
        )
        .unwrap()
        .build()
        .unwrap();
    let expected = msg.to_compressed_bytes().unwrap();
    let mut sink = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
    sink.write_bytes(&expected[..12]).unwrap();
    msg.questions[0].bit_encode(&mut sink).unwrap();
    msg.answers[0].bit_encode(&mut sink).unwrap();
    msg.answers[0].name.bit_encode(&mut sink).unwrap();
    msg.questions[0].name.bit_encode(&mut sink).unwrap();
    let bytes = sink.into_bytes();
    assert_eq!(&bytes[..expected.len()], expected);
    assert_eq!(&bytes[expected.len()..], &[0xc0, 25, 0xc0, 12]);
}

#[test]
fn failed_record_write_preserves_sink_and_registered_boundaries() {
    use bnb::{BitEncode, BitWriter, Sink};
    use dns::CompressionDict;
    let context = message(["old".parse().unwrap()]);
    let pinned = Name::builder()
        .pointer(pointer(12))
        .build_in(&context)
        .unwrap();
    let record = Record::builder_for("fresh", RData::Ns(pinned))
        .build()
        .unwrap();
    let mut sink = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
    sink.write_bytes(&[0; 12]).unwrap();
    "new"
        .parse::<Name>()
        .unwrap()
        .bit_encode(&mut sink)
        .unwrap();
    let start = sink.bit_pos() / 8;
    assert!(record.bit_encode(&mut sink).is_err());
    assert_eq!(sink.bit_pos() / 8, start);
    record.name.bit_encode(&mut sink).unwrap();
    assert_eq!(
        &sink.into_bytes()[start..],
        &[5, b'f', b'r', b'e', b's', b'h', 0]
    );
}

#[test]
fn replacing_questions_discards_appended_spellings() {
    let mut replacement = question("new".parse().unwrap());
    replacement.qtype = QType::AAAA;
    let old = "old".parse::<Name>().unwrap().encoded_name();
    let msg = Message::builder()
        .header(header())
        .encoded_question(old.clone(), QType::A, QClass::Internet)
        .questions(vec![replacement.clone()])
        .encoded_question(old, QType::A, QClass::Internet)
        .build()
        .unwrap();
    assert_eq!(
        msg.questions,
        [replacement, question("old".parse().unwrap())]
    );
}

#[test]
fn structural_build_rechecks_previously_resolved_targets() {
    let context = message(["a".parse().unwrap()]);
    let pinned = Name::builder()
        .pointer(pointer(12))
        .build_in(&context)
        .unwrap();
    let result = Message::builder()
        .header(header())
        .questions(vec![question(pinned)])
        .build_as_specified();
    assert!(matches!(
        result,
        Err(DnsError::PointerTarget { position: 12, .. })
    ));
}

#[test]
fn structural_layout_keeps_the_width_of_forbidden_pointers() {
    let mut builder = Message::builder().header(header()).never_compress();

    // Question starts: 12 + (3 + 4) = 19, then 19 + (2 + 4) = 25.
    for spelling in [
        "a".parse::<Name>().unwrap().encoded_name(),
        Name::builder()
            .pointer(pointer(12))
            .build_as_specified()
            .unwrap(),
        "b".parse::<Name>().unwrap().encoded_name(),
        Name::builder()
            .pointer(pointer(25))
            .build_as_specified()
            .unwrap(),
    ] {
        builder = builder.encoded_question(spelling, QType::A, QClass::Internet);
    }
    let msg = builder.build_as_specified().unwrap();
    assert_eq!(msg.questions[3].name, msg.questions[2].name);
    assert!(matches!(
        msg.validate(),
        Err(DnsError::PointerForbidden { .. })
    ));
}

#[test]
fn message_encoders_report_the_oversized_label_at_its_wire_position() {
    let bad = Name::from(vec![vec![b'a'; 64]]);
    let mut msg = message([Name::root()]);
    msg.questions[0].name = bad.clone();
    for result in [msg.to_bytes(), msg.to_compressed_bytes()] {
        let err = result.unwrap_err();
        assert_eq!(err.tag(), Some(dns::name::error_tag::LABEL_TOO_LONG));
        assert_eq!(err.at, 12 * 8);
    }

    // A compressed owner occupies two bytes, followed by ten bytes of framing.
    msg.questions[0].name = "a".parse().unwrap();
    let mut answer = Record::builder_for("a", RData::Ns(Name::root()))
        .build()
        .unwrap();
    answer.data = RData::Ns(bad);
    msg.answers.push(answer);
    for (result, offset) in [(msg.to_bytes(), 32), (msg.to_compressed_bytes(), 31)] {
        let err = result.unwrap_err();
        assert_eq!(err.tag(), Some(dns::name::error_tag::LABEL_TOO_LONG));
        assert_eq!(err.at, offset * 8);
    }
}

#[test]
fn pinned_names_do_not_shift_literal_error_offsets() {
    let mut msg = Message::builder()
        .header(header())
        .questions(vec![
            question("a".parse().unwrap()),
            question(Name::root()),
            question(Name::root()),
        ])
        .pointer_name(NameSlot::Question(1), Name::builder().pointer(pointer(12)))
        .unwrap()
        .build()
        .unwrap();
    msg.questions[2].name = Name::from(vec![vec![b'a'; 64]]);
    assert_eq!(msg.to_compressed_bytes().unwrap_err().at, 25 * 8);
    assert_eq!(msg.to_bytes().unwrap_err().at, 26 * 8);
}

#[test]
fn replacing_questions_clears_only_bindings_for_the_previous_section() {
    let pending = "pending".parse::<Name>().unwrap().encoded_name();
    let first = Message::builder()
        .header(header())
        .encoded_name(NameSlot::Question(0), pending.clone())
        .questions(vec![question(Name::root())])
        .build()
        .unwrap();
    assert_eq!(first.questions[0].name.to_dotted(), "pending");

    let updated = "updated".parse::<Name>().unwrap().encoded_name();
    let replacement = question("replacement".parse().unwrap());
    let answer = Record::builder_for(".", RData::Ns(Name::root()))
        .build()
        .unwrap();
    let msg = Message::builder()
        .header(header())
        .questions(vec![])
        .encoded_name(NameSlot::Question(0), pending)
        .encoded_name(NameSlot::Answer(0), updated)
        .questions(vec![replacement.clone()])
        .answers(vec![answer])
        .build()
        .unwrap();
    assert_eq!(msg.questions, [replacement]);
    assert_eq!(msg.answers[0].name.to_dotted(), "updated");
}

#[test]
fn replacing_records_clears_only_that_sections_owner_and_rdata_bindings() {
    let record = Record::builder_for("owner", RData::Ns("target".parse().unwrap()))
        .build()
        .unwrap();
    let old = "old".parse::<Name>().unwrap().encoded_name();
    let mut builder = Message::builder()
        .header(header())
        .answers(vec![record.clone()])
        .authorities(vec![record.clone()])
        .additional(vec![record.clone()]);
    for (owner, section) in [
        (NameSlot::Answer(0), RecordSection::Answer),
        (NameSlot::Authority(0), RecordSection::Authority),
        (NameSlot::Additional(0), RecordSection::Additional),
    ] {
        builder = builder.encoded_name(owner, old.clone()).encoded_name(
            NameSlot::Rdata {
                section,
                record: 0,
                name: 0,
            },
            old.clone(),
        );
    }
    let msg = builder
        .answers(vec![record.clone(), record.clone()])
        .encoded_name(
            NameSlot::Answer(1),
            "fresh".parse::<Name>().unwrap().encoded_name(),
        )
        .authorities(vec![record.clone()])
        .additional(vec![record.clone()])
        .build()
        .unwrap();
    assert_eq!(msg.answers[0], record);
    assert_eq!(msg.answers[1].name.to_dotted(), "fresh");
    assert_eq!(msg.authorities, std::slice::from_ref(&record));
    assert_eq!(msg.additional, [record]);
}

#[test]
fn compressed_streaming_fields_require_byte_alignment() {
    use bnb::{BitEncode, BitWriter, ErrorKind};
    use dns::CompressionDict;
    let name: Name = "x".parse().unwrap();
    let record = Record::builder_for("x", RData::Ns(name.clone()))
        .build()
        .unwrap();
    for bits in 1..8 {
        for record_field in [false, true] {
            let mut sink = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
            sink.write_bits(0, bits).unwrap();
            let error = if record_field {
                record.bit_encode(&mut sink)
            } else {
                name.bit_encode(&mut sink)
            }
            .unwrap_err();
            assert_eq!(error.kind, ErrorKind::NotByteAligned);
            assert_eq!(error.at, bits as usize);
            assert_eq!(sink.bit_len(), bits as usize);
        }
    }
}

#[test]
fn literal_record_errors_retain_the_enclosing_sink_offset() {
    use bnb::{BitEncode, BitWriter, Sink};
    let mut record = Record::builder_for("x", RData::Ns(Name::root()))
        .build()
        .unwrap();
    record.name = Name::from(vec![vec![0; 64]]);
    let mut sink = BitWriter::new();
    sink.write_bytes(&[0; 12]).unwrap();
    assert_eq!(record.bit_encode(&mut sink).unwrap_err().at, 96);
    assert_eq!(sink.bit_len(), 96);
}

#[test]
fn message_errors_and_compressed_alignment_follow_the_enclosing_sink() {
    use bnb::{BitEncode, BitWriter, ErrorKind};
    use dns::CompressionDict;
    let mut msg = message([Name::root()]);
    for bits in [0, 1, 7, 8, 16] {
        for compressed in [false, true] {
            msg.questions[0].name = Name::root();
            let mut sink = BitWriter::new();
            if compressed {
                sink = sink.with_scratch(Box::new(CompressionDict::new()));
            }
            sink.write_bits(0, bits).unwrap();
            if compressed && bits % 8 != 0 {
                let error = msg.bit_encode(&mut sink).unwrap_err();
                assert_eq!(error.kind, ErrorKind::NotByteAligned);
                assert_eq!(error.at, bits as usize);
                assert_eq!(sink.bit_len(), bits as usize);
                continue;
            }
            msg.questions[0].name = Name::from(vec![vec![0; 64]]);
            let error = msg.bit_encode(&mut sink).unwrap_err();
            assert_eq!(error.at, bits as usize + 96);
            assert_eq!(sink.bit_len(), bits as usize);
        }
    }
}

#[test]
fn oversized_record_payload_errors_follow_the_enclosing_sink() {
    use bnb::{BitEncode, BitWriter, ErrorKind, Sink};
    use dns::CompressionDict;
    let record = Record::builder_for(
        ".",
        RData::Txt {
            bytes: vec![0; 65536],
        },
    )
    .build_as_specified();
    assert!(record.is_err());
    let mut record = Record::builder_for(".", RData::Txt { bytes: vec![] })
        .build()
        .unwrap();
    record.data = RData::Txt {
        bytes: vec![0; 65536],
    };
    for base in [0, 12, 24] {
        for compressed in [false, true] {
            let mut sink = BitWriter::new();
            if compressed {
                sink = sink.with_scratch(Box::new(CompressionDict::new()));
            }
            sink.write_bytes(&vec![0; base]).unwrap();
            let error = record.bit_encode(&mut sink).unwrap_err();
            assert!(matches!(
                error.kind,
                ErrorKind::CountOutOfRange {
                    count: 65536,
                    bits: 16
                }
            ));
            // Root, type, class and TTL precede RDLENGTH.
            assert_eq!(error.at, (base + 9) * 8);
            assert_eq!(sink.bit_len(), base * 8);
        }
    }
}

#[test]
fn rejected_name_write_does_not_register_an_unwritten_target() {
    use bnb::{BitEncode, BitWriter};
    use dns::CompressionDict;
    let name: Name = "abcdefghijklmnop".parse().unwrap();
    let mut sink = BitWriter::new().with_scratch(Box::new(CompressionDict::new()));
    sink.write_bits(0, 4).unwrap();
    assert!(
        bnb::codecs::prefixed::write_list::<_, bnb::u4, _>(std::slice::from_ref(&name), &mut sink)
            .is_err()
    );
    assert_eq!(sink.bit_len(), 4);
    sink.write_bits(0, 4).unwrap();
    name.bit_encode(&mut sink).unwrap();
    assert_eq!(&sink.into_bytes()[1..], &name.to_bytes().unwrap());
}

#[test]
fn compression_round_trips_binary_names_across_the_pointer_offset_limit() {
    let suffix = vec![0, 0xff, 0xc0, b'.'];
    let names = (0u16..700)
        .map(|index| {
            let mut label = vec![b'x'; 31];
            label[..2].copy_from_slice(&index.to_be_bytes());
            Name::from(vec![label, suffix.clone()])
        })
        .collect::<Vec<_>>();
    let mut msg = message(names.clone());
    msg.questions.extend(names.iter().cloned().map(question));
    for policy in [Policy::Allow, Policy::LiteralOnly, Policy::Never] {
        msg.compression = policy;
        let wire = msg.to_compressed_bytes().unwrap();
        assert!(wire.len() > 0x4000);
        let mut decoded = Message::decode_exact(&wire).unwrap();
        assert_eq!(decoded.questions, msg.questions);
        // Encoding policies are caller metadata and are absent from the wire.
        decoded.compression = policy;
        let again = decoded.to_compressed_bytes().unwrap();
        assert!(
            again == wire,
            "policy {policy:?} changed the repeated encoding"
        );
    }
}

#[test]
fn caa_tag_count_errors_identify_the_tag_length_octet() {
    use bnb::{BitEncode, BitWriter, ErrorKind, Sink};
    use dns::CompressionDict;
    let mut record = Record::builder_for(".", RData::Txt { bytes: vec![] })
        .build()
        .unwrap();
    record.data = RData::Caa {
        flags: 0,
        tag_length: 0,
        tag: vec![0; 256],
        value: vec![],
    };
    for base in [0, 12] {
        for compressed in [false, true] {
            let mut sink = BitWriter::new();
            if compressed {
                sink = sink.with_scratch(Box::new(CompressionDict::new()));
            }
            sink.write_bytes(&vec![0; base]).unwrap();
            let error = record.bit_encode(&mut sink).unwrap_err();
            assert!(matches!(
                error.kind,
                ErrorKind::CountOutOfRange {
                    count: 256,
                    bits: 8
                }
            ));
            assert_eq!(error.at, (base + 12) * 8);
            assert_eq!(sink.bit_len(), base * 8);
        }
    }
}

#[test]
fn invalid_literal_labels_report_their_own_position() {
    use bnb::{BitEncode, BitWriter};
    use dns::CompressionDict;
    for (labels, label_at) in [
        (vec![vec![b'x'], vec![]], 2),
        (vec![vec![b'x'; 63]; 4], 192),
    ] {
        let name = Name::from(labels);
        for compressed in [false, true] {
            let mut sink = BitWriter::new();
            if compressed {
                sink = sink.with_scratch(Box::new(CompressionDict::new()));
            }
            sink.write_bits(0, 8).unwrap();
            assert_eq!(
                name.bit_encode(&mut sink).unwrap_err().at,
                (1 + label_at) * 8
            );
            assert_eq!(sink.bit_len(), 8);
        }
        let mut msg = message([Name::root()]);
        msg.questions[0].name = name;
        assert_eq!(msg.to_bytes().unwrap_err().at, (12 + label_at) * 8);
        assert_eq!(
            msg.to_compressed_bytes().unwrap_err().at,
            (12 + label_at) * 8
        );
    }
}

#[test]
fn automatic_header_count_overflow_identifies_the_correct_field() {
    let mut msg = message([]);
    let q = question(Name::root());
    let r = Record::builder_for(".", RData::Ns(Name::root()))
        .build()
        .unwrap();
    for (index, field, at) in [
        (0, "qdcount", 32),
        (1, "ancount", 48),
        (2, "nscount", 64),
        (3, "arcount", 80),
    ] {
        if index == 0 {
            msg.questions = vec![q.clone(); 65536];
        } else {
            let records = match index {
                1 => &mut msg.answers,
                2 => &mut msg.authorities,
                _ => &mut msg.additional,
            };
            *records = vec![r.clone(); 65536];
        }
        for result in [msg.to_bytes(), msg.to_compressed_bytes()] {
            let error = result.unwrap_err();
            assert_eq!(error.at, at);
            assert_eq!(error.field, Some(field));
        }
        msg.questions.clear();
        msg.answers.clear();
        msg.authorities.clear();
        msg.additional.clear();
    }
}
