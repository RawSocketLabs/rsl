//! End-to-end document and stream checks.
#![cfg(feature = "derive")]
use xml::{Case, DecodeError, Decoder, Document, ErrorKind, Limits, xml};
const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
#[xml(from, ns = "urn:d")]
#[derive(Debug, PartialEq)]
enum Command {
    Reboot,
    SetChannel(u16),
    Name(String),
}
#[xml(from,ns=SOAP,rename_all=Case::Pascal)]
#[derive(Debug, PartialEq)]
struct Envelope<T> {
    #[xml(wrapped)]
    body: T,
}
type Message = Envelope<Command>;
const SAMPLE: &str = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:d="urn:d" note=">"><!-- </s:Envelope> --><?note >?><s:Body><d:Name>測&amp;<![CDATA[</x>]]></d:Name></s:Body></s:Envelope>"#;

#[test]
fn composition_and_lookup() {
    let command: Command = 42u16.into();
    let message: Message = command.into();
    let bytes = message.to_bytes().unwrap();
    assert_eq!(Message::decode_exact(&bytes).unwrap(), message);
    let doc = Document::parse(&bytes).unwrap();
    let body = doc.root().child((SOAP, "Body")).unwrap();
    assert!(body.find_child("SetChannel").is_none());
    assert_eq!(
        body.child(("urn:d", "SetChannel")).unwrap().text().unwrap(),
        "42"
    );
    let doc = Document::parse(b"<r><a id='1'/><a id='2'>x&amp;<![CDATA[y]]></a></r>").unwrap();
    assert_eq!(
        doc.root()
            .children_named("a")
            .map(|n| n.attribute("id").unwrap())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert_eq!(doc.root().children().last().unwrap().text().unwrap(), "x&y");
    assert!(doc.root().text().is_err());
    assert!(Document::parse(b"<r/><r/>").is_err());
}

#[test]
fn tree_queries_distinguish_sibling_namespaces_and_skip_descendants() {
    let doc = Document::parse(
        br#"<r xmlns="urn:a" xmlns:b="urn:b" xmlns:x="urn:&#97;">
            <b:id>one</b:id><name><id>nested</id></name>
            <id>two</id><id xmlns="">three</id><x:id>four</x:id>
        </r>"#,
    )
    .unwrap();
    let root = doc.root();
    assert_eq!(
        root.children_named(("urn:a", "id"))
            .map(|node| node.text().unwrap())
            .collect::<Vec<_>>(),
        ["two", "four"]
    );
    assert_eq!(root.child(("urn:b", "id")).unwrap().text().unwrap(), "one");
    assert_eq!(root.child("id").unwrap().text().unwrap(), "three");
    assert!(root.find_child("x:id").is_none());
}

#[test]
fn all_splits() {
    let bytes = SAMPLE.as_bytes();
    let expected = Message::decode_exact(bytes).unwrap();
    for i in 0..bytes.len() {
        let mut stream = Decoder::default().stream();
        stream.receive(&bytes[..i]).unwrap();
        assert!(stream.next_owned::<Message>().unwrap().is_none());
        stream.receive(&bytes[i..]).unwrap();
        assert_eq!(stream.peek::<Message>().unwrap().unwrap(), expected);
        assert_eq!(stream.remaining(), bytes);
        assert_eq!(stream.next_owned::<Message>().unwrap().unwrap(), expected);
        stream.finish().unwrap();
    }
}
#[xml]
struct Label<'a>(&'a str);

#[test]
fn byte_chunks_and_multiple_frames() {
    let mut stream = Decoder::default().stream();
    for b in SAMPLE.bytes() {
        stream.receive(&[b]).unwrap();
        let _ = stream.peek::<Message>().unwrap();
    }
    assert_eq!(stream.finish(), Err(DecodeError::Undrained));
    stream.receive(b"<Label>hello</Label><Label>").unwrap();
    assert!(stream.next_owned::<Message>().unwrap().is_some());
    assert_eq!(stream.next_borrowed::<Label>().unwrap().unwrap().0, "hello");
    assert_eq!(stream.remaining(), b"<Label>");
    assert!(matches!(stream.finish(),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Incomplete));
    stream.receive(b"end</Label>").unwrap();
    assert_eq!(stream.next_borrowed::<Label>().unwrap().unwrap().0, "end");
    stream.finish().unwrap();
    let (label, tail) = xml::decode_prefix::<Label>(b"<Label>a</Label>\xc3").unwrap();
    assert_eq!(label.0, "a");
    assert_eq!(tail, b"\xc3");
}
#[test]
fn limits_and_terminal_errors() {
    let mut stream = Decoder::builder()
        .limits(Limits {
            bytes: 20,
            ..Limits::default()
        })
        .build()
        .unwrap()
        .stream();
    stream.receive(b"<Label>").unwrap();
    assert!(stream.receive(&[0; 14]).is_err());
    assert_eq!(stream.remaining(), b"<Label>");
    stream.receive(b"</bad>").unwrap();
    assert!(stream.next_borrowed::<Label>().is_err());
    assert!(stream.receive(b"").is_err());
    let mut stream = Decoder::default().stream();
    stream
        .receive(SAMPLE.replace("urn:d", "urn:wrong").as_bytes())
        .unwrap();
    assert!(stream.next_owned::<Message>().is_err());
}

#[test]
fn located() {
    let input = SAMPLE.replace("d:Name", "d:SetChannel");
    let err = Decoder::default()
        .decode_located::<Message>(input.as_bytes())
        .unwrap_err();
    assert_eq!(err.path, "/Envelope/Body/SetChannel");
    assert_eq!(err.offset, input.find("<d:SetChannel>").unwrap());
    assert!(matches!(err.kind, DecodeError::Value(_)));
}

#[test]
fn encoder_and_buffers() {
    let message: Message = Command::Reboot.into();
    let encoder = xml::Encoder::new()
        .prefix(SOAP, "s")
        .unwrap()
        .prefix("urn:d", "d")
        .unwrap()
        .indent(2)
        .declaration(true)
        .expand_empty(true);
    let text = encoder.to_xml(&message).unwrap();
    assert!(text.contains("\n    <d:Reboot xmlns:d=\"urn:d\"></d:Reboot>\n  </s:Body>"));
    assert_eq!(Message::decode_exact(text.as_bytes()).unwrap(), message);
    let mut short = [1; 4];
    assert_eq!(
        message.encode_slice(&mut short),
        Err(xml::EncodeError::InsufficientCapacity)
    );
    assert_eq!(short, [1; 4]);
    let mut output = vec![9];
    message.encode_into(&mut output).unwrap();
    assert_eq!(&output[1..], message.to_bytes().unwrap());
    let exact = Message::decoder()
        .fidelity(xml::Fidelity::Exact)
        .capture_exact(&output[1..])
        .unwrap();
    assert!(encoder.to_vec(&exact).is_err());
}

#[test]
fn stream_rejects_stalled_frames_and_malformed_input() {
    let mut stream = Decoder::builder()
        .limits(Limits {
            bytes: 7,
            ..Limits::default()
        })
        .build()
        .unwrap()
        .stream();
    stream.receive(b"<Label>").unwrap();
    assert!(
        matches!(stream.next_borrowed::<Label>(),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Limit)
    );
    for input in [
        b"\xff".as_slice(),
        b"<Label>\xff",
        b"<Label>&bad;</Label>",
        b"<!DOCTYPE Label>",
    ] {
        let mut stream = Decoder::default().stream();
        stream.receive(input).unwrap();
        assert!(stream.finish().is_err());
        assert!(stream.receive(b"more").is_err());
    }
}
#[test]
fn prefix_and_event_peek() {
    let bytes = b"<Label>one</Label><Label>two</Label>";
    let (first, rest) = Label::decode_prefix(bytes).unwrap();
    assert_eq!(first.0, "one");
    assert_eq!(Label::decode_exact(rest).unwrap().0, "two");
    let mut r = xml::Reader::new(rest);
    assert!(matches!(r.peek().unwrap(), Some(xml::Event::Start(_))));
    assert!(matches!(
        r.next_event().unwrap(),
        Some(xml::Event::Start(_))
    ));
}

#[test]
fn malformed_completed_tokens_before_truncation() {
    for input in [
        b"<Label x=>".as_slice(),
        b"<Label>&bad;",
        b"<Label><x:bad/>",
    ] {
        let mut stream = Decoder::default().stream();
        stream.receive(input).unwrap();
        assert!(
            matches!(stream.finish(),Err(DecodeError::Xml(e)) if e.kind!=ErrorKind::Incomplete)
        );
        assert!(stream.receive(b"more").is_err());
    }
    for input in [
        b"<Label x=".as_slice(),
        b"<Label>&amp",
        b"<Label>\xc3",
        b"<Label><![CDATA[",
    ] {
        let mut stream = Decoder::default().stream();
        stream.receive(input).unwrap();
        assert!(
            matches!(stream.finish(),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Incomplete)
        );
        assert!(stream.receive(b"more").is_ok());
    }
}

#[test]
fn split_names_and_checked_offsets_survive_compaction() {
    #[xml(ns = "u", name = "項")]
    struct Entry(String);
    let input = "<前:項 xmlns:前='u'>測</前:項 >";
    for split in 1..input.len() {
        let mut stream = Decoder::default().stream();
        stream
            .receive(b"<Label>some preceding data for compaction</Label>")
            .unwrap();
        stream.receive(&input.as_bytes()[..split]).unwrap();
        stream.next_borrowed::<Label>().unwrap().unwrap();
        assert!(stream.peek::<Entry>().unwrap().is_none());
        stream.receive(&input.as_bytes()[split..]).unwrap();
        assert_eq!(stream.next_owned::<Entry>().unwrap().unwrap().0, "測");
        stream.finish().unwrap();
    }
    let mut stream = Decoder::default().stream();
    let first = b"<Label>abc\xe6";
    stream.receive(first).unwrap();
    assert!(stream.peek::<Label>().unwrap().is_none());
    stream.receive(b"\xb8\xac\0</Label>").unwrap();
    assert!(
        matches!(stream.peek::<Label>(),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Character && e.offset==first.len()+2)
    );
}

#[test]
fn bulk_scans_respect_byte_limits_and_leave_the_suffix_unread() {
    let text = "x".repeat(16384);
    let input = format!("<Label>{text}</Label>");
    let decoder = Decoder::builder()
        .limits(Limits {
            bytes: input.len(),
            ..Limits::default()
        })
        .build()
        .unwrap();
    let mut batch = input.as_bytes().to_vec();
    batch.push(0xff);
    let (label, tail) = decoder.decode_prefix::<Label>(&batch).unwrap();
    assert_eq!(label.0, text);
    assert_eq!(tail, [0xff]);
    for oversized in [
        format!("<Label>{text}more than the limit</Label>"),
        format!("<{text}more_than_the_limit/>"),
    ] {
        assert!(
            matches!(decoder.decode_prefix::<Label>(oversized.as_bytes()),Err(DecodeError::Xml(e)) if e.kind==ErrorKind::Limit && e.offset==input.len())
        );
    }
}

#[test]
fn closing_names_are_bounded_even_with_a_complete_suffix() {
    let input = "<Label>測</Label>";
    let close = input.find("</").unwrap();
    let batch = [input.as_bytes(), b"<Label>next</Label>"].concat();
    for bytes in close..=input.len() {
        let decoder = Decoder::builder()
            .limits(Limits {
                bytes,
                ..Limits::default()
            })
            .build()
            .unwrap();
        let result = decoder.decode_prefix::<Label>(&batch);
        if bytes == input.len() {
            let (label, rest) = result.unwrap();
            assert_eq!(label.0, "測");
            assert_eq!(rest, b"<Label>next</Label>");
        } else {
            assert!(
                matches!(result, Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Limit && e.offset == bytes)
            );
        }
    }
}

#[test]
fn exact_and_spaced_unicode_ends_survive_every_split() {
    #[xml(name = "項", ns = "u")]
    #[derive(Debug, PartialEq)]
    struct Entry(String);

    for end in ["</前:項>", "</前:項 \t\r\n>"] {
        let input = format!("<前:項 xmlns:前='u'>v{end}");
        for split in 0..input.len() {
            let mut stream = Decoder::default().stream();
            stream.receive(&input.as_bytes()[..split]).unwrap();
            assert_eq!(stream.peek::<Entry>().unwrap(), None);
            stream.receive(&input.as_bytes()[split..]).unwrap();
            stream.receive(b"\xff").unwrap();
            assert_eq!(stream.peek::<Entry>().unwrap(), Some(Entry("v".into())));
            assert_eq!(
                stream.next_owned::<Entry>().unwrap(),
                Some(Entry("v".into()))
            );
            assert_eq!(stream.remaining(), b"\xff");
        }
    }
}

#[test]
fn near_matches_never_close_a_frame_and_failures_are_sticky() {
    let start = "<Label xmlns:p='u' xmlns:q='u'><p:x>";
    for end in ["</p:xx>", "</p:X>", "</q:x>", "</p:>", "</p:x2 >"] {
        let input = format!("{start}{end}</Label>");
        for split in start.len()..=start.len() + end.len() {
            let mut stream = Decoder::default().stream();
            stream.receive(&input.as_bytes()[..split]).unwrap();
            if split < start.len() + end.len() {
                assert!(stream.peek::<Label>().unwrap().is_none());
            }
            stream.receive(&input.as_bytes()[split..]).unwrap();
            let Err(DecodeError::Xml(error)) = stream.peek::<Label>() else {
                panic!("expected a mismatch for {end} at split {split}")
            };
            assert_eq!(error.kind, ErrorKind::Mismatch);
            assert_eq!(error.offset, start.len());
            assert_eq!(stream.receive(b""), Err(DecodeError::Xml(error)));
            assert_eq!(stream.remaining(), input.as_bytes());
        }
    }
}

#[test]
fn framing_stops_at_markup_across_text_blocks() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Text(String);

    for n in [15, 16, 17, 18, 272, 273, 274, 528, 529, 530, 4096] {
        let prefix = "x".repeat(n);
        let input = format!("<Text>{prefix}<![CDATA[<]]>測&amp;</Text><Text>end</Text>");
        for size in [17, 256, 273, input.len()] {
            let mut stream = Decoder::default().stream();
            let mut values = Vec::new();
            for chunk in input.as_bytes().chunks(size) {
                stream.receive(chunk).unwrap();
                while let Some(value) = stream.next_owned::<Text>().unwrap() {
                    values.push(value);
                }
            }
            stream.finish().unwrap();
            assert_eq!(values, [Text(format!("{prefix}<測&")), Text("end".into())]);
        }
    }
}

#[test]
fn direct_read_compacts_partial_utf8_and_preserves_borrowed_frames() {
    let mut stream = Decoder::builder()
        .limits(Limits {
            bytes: 24,
            ..Limits::default()
        })
        .build()
        .unwrap()
        .stream();
    stream.receive(b"<Label>a</Label><Label>\xe6").unwrap();
    assert!(
        matches!(stream.receive_buffer(1), Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Limit)
    );
    assert_eq!(stream.next_borrowed::<Label>().unwrap().unwrap().0, "a");
    assert!(stream.peek::<Label>().unwrap().is_none());
    let mut buffer = stream.receive_buffer(usize::MAX).unwrap();
    assert_eq!(buffer.len(), 16);
    buffer.fill(0xff);
    buffer[..2].copy_from_slice(b"\xb8\xac");
    buffer.commit(2).unwrap();
    assert!(matches!(stream.finish(), Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Incomplete));
    stream.receive(b"</Label>").unwrap();
    assert_eq!(stream.peek::<Label>().unwrap().unwrap().0, "測");
    assert_eq!(stream.next_borrowed::<Label>().unwrap().unwrap().0, "測");
    stream.finish().unwrap();
    stream.receive(b"<Label></bad>").unwrap();
    let failure = stream.next_borrowed::<Label>().err().unwrap();
    assert_eq!(stream.receive_buffer(8).err(), Some(failure));
}

#[test]
fn guarded_spans_preserve_delimiters_at_every_split() {
    #[xml]
    struct Text(String);

    for body in [
        "x".repeat(530),
        ">".repeat(530),
        "測> <Text/>".repeat(27),
        ">-x>]x>?x>xx".repeat(47),
        "<v>23.7</v> ".repeat(47),
    ] {
        let input = format!(
            r#"<Text a='x">>>' b="y'>>>"><!--{body}--><?meta {body}?><![CDATA[{body}]]></Text>"#
        );
        for split in 0..input.len() {
            let mut stream = Decoder::default().stream();
            stream.receive(&input.as_bytes()[..split]).unwrap();
            assert!(stream.peek::<Text>().unwrap().is_none(), "split {split}");
            stream.receive(&input.as_bytes()[split..]).unwrap();
            stream.receive(b"<Text>next</Text>").unwrap();
            assert_eq!(stream.next_owned::<Text>().unwrap().unwrap().0, body);
            assert_eq!(stream.remaining(), b"<Text>next</Text>");
            assert_eq!(stream.next_owned::<Text>().unwrap().unwrap().0, "next");
            stream.finish().unwrap();
        }
    }
}

#[test]
fn false_terminators_resume_across_single_byte_reads_and_truncated_endings() {
    #[xml(name = "Label")]
    struct Owned(String);

    for (open, body, close, expected) in [
        ("<!--", "-></Label>", "-->", ""),
        ("<!--", ">-x>-></Label>", "-->", ""),
        ("<![CDATA[", ">]x>]]x></Label>]", "]]>", ">]x>]]x></Label>]"),
        ("<?meta ", ">?x>></Label>?", "?>", ""),
    ] {
        let prefix = format!("<Label>{open}{body}");
        for end in 0..close.len() {
            let truncated = format!("{prefix}{}", &close[..end]);
            let mut stream = Decoder::default().stream();
            stream.receive(truncated.as_bytes()).unwrap();
            assert!(stream.peek::<Label>().unwrap().is_none());
            assert!(matches!(stream.finish(), Err(DecodeError::Xml(e))
                if e.kind == ErrorKind::Incomplete && e.offset == truncated.len()));
        }

        let input = format!("{prefix}{close}ok</Label>");
        let mut stream = Decoder::default().stream();
        for byte in &input.as_bytes()[..input.len() - 1] {
            stream.receive(core::slice::from_ref(byte)).unwrap();
            assert!(stream.next_owned::<Owned>().unwrap().is_none());
        }
        stream.receive(b"><Label>next</Label>").unwrap();
        assert_eq!(
            stream.next_owned::<Owned>().unwrap().unwrap().0,
            format!("{expected}ok")
        );
        assert_eq!(stream.remaining(), b"<Label>next</Label>");
    }
}

#[test]
fn marker_search_still_checks_skipped_characters() {
    for open in ["<!--", "<![CDATA[", "<?meta "] {
        let prefix = format!("<Label>{open}>{}", ">".repeat(530));
        for invalid in [0, 0xff] {
            let mut stream = Decoder::default().stream();
            stream.receive(prefix.as_bytes()).unwrap();
            stream.receive(&[invalid]).unwrap();
            assert!(matches!(stream.peek::<Label>(), Err(DecodeError::Xml(e))
                if e.kind == ErrorKind::Character && e.offset == prefix.len()));
        }
    }
}

#[test]
fn guarded_spans_stop_at_invalid_markup_and_byte_limits() {
    for prefix in ["<Label a='", "<Label b=\"", "<Label "] {
        let start = format!("{prefix}{}", "x".repeat(530));
        let input = format!("{start}<bad/>");
        for split in [0, 17, 273, start.len()] {
            let mut stream = Decoder::default().stream();
            stream.receive(&input.as_bytes()[..split]).unwrap();
            assert!(stream.peek::<Label>().unwrap().is_none());
            stream.receive(&input.as_bytes()[split..]).unwrap();
            assert!(matches!(stream.peek::<Label>(), Err(DecodeError::Xml(e))
                if e.kind == ErrorKind::Syntax && e.offset == start.len()));
        }
    }

    let decoder = Decoder::builder()
        .limits(Limits {
            bytes: 301,
            ..Limits::default()
        })
        .build()
        .unwrap();
    for (open, close) in [
        ("<!--", "-->"),
        ("<![CDATA[", "]]>"),
        ("<?meta ", "?>"),
        ("<x a='", "'/>"),
    ] {
        let prefix = format!("<Label>{open}{}", "x".repeat(530));
        let input = format!("{prefix}{close}</Label>");
        assert!(matches!(decoder.decode_prefix::<Label>(input.as_bytes()),
            Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Limit && e.offset == 301));
        let mut stream = Decoder::default().stream();
        stream.receive(prefix.as_bytes()).unwrap();
        assert!(stream.peek::<Label>().unwrap().is_none());
        assert!(matches!(stream.finish(), Err(DecodeError::Xml(e))
            if e.kind == ErrorKind::Incomplete && e.offset == prefix.len()));
    }
}

#[test]
fn exact_documents_supersede_partial_scans_and_include_the_epilog() {
    let body = "<Label>測</Label><!--tail--><?ok?>".as_bytes();
    for split in 0..body.len() {
        let mut stream = Decoder::default().stream();
        stream.receive(&body[..split]).unwrap();
        if split < "<Label>測</Label>".len() {
            assert!(stream.try_next::<Label>().unwrap().is_none());
        }
        assert!(stream.next_exact::<Label>(body.len()).unwrap().is_none());
        assert_eq!(stream.remaining(), &body[..split]);
        stream.receive(&body[split..]).unwrap();
        stream.receive(b"<Label>next</Label>\xff").unwrap();
        assert_eq!(
            stream.next_exact::<Label>(body.len()).unwrap().unwrap().0,
            "測"
        );
        assert_eq!(stream.try_next::<Label>().unwrap().unwrap().0, "next");
        assert_eq!(stream.remaining(), b"\xff");
    }
}

#[test]
fn exact_size_rejection_is_recoverable_but_document_failure_is_terminal() {
    let input = b"<Label>x</Label>";
    let mut stream = Decoder::builder()
        .limits(Limits {
            bytes: input.len(),
            ..Limits::default()
        })
        .build()
        .unwrap()
        .stream();
    stream.receive(input).unwrap();
    for len in [0, input.len() + 1, usize::MAX] {
        assert!(
            matches!(stream.next_exact::<Label>(len), Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Limit)
        );
        assert_eq!(stream.remaining(), input);
    }
    assert_eq!(
        stream.next_exact::<Label>(input.len()).unwrap().unwrap().0,
        "x"
    );
    stream.finish().unwrap();

    for document in [
        b"<Label>x".as_slice(),
        b"<Label/><Label/>",
        b"<Other/>",
        b"<Label>\xff</Label>",
    ] {
        let mut stream = Decoder::default().stream();
        stream.receive(document).unwrap();
        stream.receive(b"</Label>").unwrap();
        let err = stream.next_exact::<Label>(document.len()).err().unwrap();
        assert_eq!(stream.try_next::<Label>().err(), Some(err));
        assert_eq!(stream.next_exact::<Label>(0).err(), Some(err));
        assert_eq!(stream.receive(b""), Err(err));
        assert_eq!(stream.finish(), Err(err));
        assert_eq!(stream.remaining(), [document, b"</Label>"].concat());
    }
}

#[test]
fn dispatch_retries_model_errors_but_latches_invalid_xml() {
    #[xml(name = "Label")]
    struct Number(u32);
    let mut stream = Decoder::default().stream();
    stream
        .receive(b"<Label>abc</Label><Label>123</Label>")
        .unwrap();
    assert!(matches!(
        stream.try_next::<Number>(),
        Err(DecodeError::Value(_))
    ));
    assert_eq!(stream.try_next::<Label>().unwrap().unwrap().0, "abc");
    assert_eq!(stream.try_next::<Number>().unwrap().unwrap().0, 123);
    stream.finish().unwrap();

    for bad in [
        b"<Other>&bad;</Other>".as_slice(),
        b"<Other><a/></Wrong>",
        b"<Other a='1' a='2'/>",
    ] {
        let mut stream = Decoder::default().stream();
        stream.receive(bad).unwrap();
        let err = stream.try_next::<Label>().err().unwrap();
        assert!(matches!(err, DecodeError::Xml(_)));
        assert_eq!(stream.receive(b""), Err(err));
        assert_eq!(stream.remaining(), bad);
    }
}

#[test]
fn dispatch_never_calls_user_code_on_a_speculative_boundary() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use xml::{ElementReader, Match, Name, XmlDecode, XmlElement};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    struct Hook(String);
    impl XmlElement for Hook {
        fn element_name(&self) -> Name<'_> {
            "Hook".into()
        }
        fn match_name(name: Name<'_>) -> Match {
            if name == "Hook".into() {
                Match::Exact
            } else {
                Match::None
            }
        }
    }
    impl<'de> XmlDecode<'de> for Hook {
        fn xml_decode(e: &mut ElementReader<'de, '_>) -> Result<Self, DecodeError> {
            CALLS.fetch_add(1, Ordering::Relaxed);
            e.text().map(Self)
        }
    }
    let mut stream = Decoder::default().stream();
    let input = b"<Hook><![CDATA[</Hook>]]></Hook>";
    for byte in &input[..input.len() - 1] {
        stream.receive(&[*byte]).unwrap();
        assert!(stream.try_next::<Hook>().unwrap().is_none());
        assert!(stream.next_exact::<Hook>(input.len()).unwrap().is_none());
    }
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
    stream.receive(b">").unwrap();
    assert_eq!(stream.try_next::<Hook>().unwrap().unwrap().0, "</Hook>");
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    stream.finish().unwrap();
}

#[test]
fn retries_never_validate_a_suffix_or_reuse_a_model_result() {
    let mut stream = Decoder::default().stream();
    stream.receive(SAMPLE.as_bytes()).unwrap();
    assert_eq!(stream.finish(), Err(DecodeError::Undrained));
    let bad = b"<Other xmlns:p='u' xmlns:q='u'><x p:a='1' q:a='2'/></Other>";
    stream.receive(bad).unwrap();
    for _ in 0..4 {
        assert!(matches!(
            stream.try_next::<Label>(),
            Err(DecodeError::Unexpected)
        ));
    }
    assert_eq!(
        stream.try_next::<Message>().unwrap().unwrap(),
        Message::decode_exact(SAMPLE.as_bytes()).unwrap()
    );
    assert_eq!(stream.remaining(), bad);
    let error = stream.peek::<Message>().err().unwrap();
    assert!(matches!(error, DecodeError::Xml(_)));
    assert_eq!(stream.receive(b""), Err(error));
    assert_eq!(stream.finish(), Err(error));
}

#[test]
fn exact_length_revalidates_beyond_a_peeked_root() {
    let mut stream = Decoder::default().stream();
    let input = b"<Label>ok</Label><!--bad\x01-->";
    stream.receive(input).unwrap();
    assert_eq!(stream.peek::<Label>().unwrap().unwrap().0, "ok");
    assert!(matches!(stream.next_exact::<Label>(input.len()),
        Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Character));
}
