//! Wire examples for XML namespace scope, values, limits and writer state.
use std::borrow::Cow;
use xml::{ErrorKind as K, Event, Limits, Name, Reader, Writer};

fn drain(mut r: Reader<'_>) -> Result<(), K> {
    while r.next_event().map_err(|e| e.kind)?.is_some() {}
    Ok(())
}

#[test]
fn soap_scope_and_empty_children() {
    let mut r=Reader::new(br#"<Envelope xmlns="urn:soap" xmlns:d="urn:device">
<Body><d:Call d:x="1" x="2" xmlns:d="urn:inner"/><d:Call/><Note xmlns=""/><More/></Body></Envelope>"#);
    let mut names = Vec::new();
    let mut stack = Vec::new();
    while let Some(event) = r.next_event().unwrap() {
        match event {
            Event::Start(e) => {
                if e.name().namespace == "urn:inner" {
                    assert_eq!(e.attribute(("urn:inner", "x")), Some("1"));
                    assert_eq!(e.attribute("x"), Some("2"));
                    assert_eq!(e.attributes.len(), 2);
                }
                names.push((e.name().namespace.to_owned(), e.tag.qualified));
                stack.push(e.tag);
            }
            Event::End(tag) => assert_eq!(stack.pop().unwrap().name(), tag.name()),
            _ => {}
        }
    }
    assert!(stack.is_empty());
    assert_eq!(
        names
            .iter()
            .map(|(ns, q)| (ns.as_str(), *q))
            .collect::<Vec<_>>(),
        [
            ("urn:soap", "Envelope"),
            ("urn:soap", "Body"),
            ("urn:inner", "d:Call"),
            ("urn:device", "d:Call"),
            ("", "Note"),
            ("urn:soap", "More")
        ]
    );
}

#[test]
fn declaration_text_and_misc() {
    let mut r=Reader::new("\u{feff}<?xml version='1.0' encoding='utf-8'?><?go now?><é xml:lang='en'>plain<!--ok--><![CDATA[&]]>&#x41;&#66;\r\n&amp;</é>".as_bytes());
    assert!(matches!(r.next_event(), Ok(Some(Event::Declaration(_)))));
    assert!(matches!(
        r.next_event(),
        Ok(Some(Event::ProcessingInstruction("go now")))
    ));
    let Some(Event::Start(e)) = r.next_event().unwrap() else {
        panic!()
    };
    assert_eq!(
        e.attribute(("http://www.w3.org/XML/1998/namespace", "lang")),
        Some("en")
    );
    assert!(matches!(
        r.next_event(),
        Ok(Some(Event::Text(Cow::Borrowed("plain"))))
    ));
    assert!(matches!(r.next_event(), Ok(Some(Event::Comment("ok")))));
    assert!(matches!(
        r.next_event(),
        Ok(Some(Event::CData(Cow::Borrowed("&"))))
    ));
    assert!(matches!(r.next_event(),Ok(Some(Event::Text(t))) if t=="AB\n&"));
    drain(r).unwrap();
}

#[test]
fn reject_invalid_documents() {
    for (s, k) in [
        ("<a><b/></a><c/>", K::Syntax),
        ("<a>", K::Incomplete),
        ("<p:a/>", K::Namespace),
        ("<a xmlns:xml='urn:o'/>", K::Namespace),
        ("<a xmlns:p=''/>", K::Namespace),
        (
            "<a xmlns='http://www.w3.org/XML/1998/namespace'/>",
            K::Namespace,
        ),
        ("<a xmlns:q='u' xmlns:p='u' q:b='1' p:b='2'/>", K::Duplicate),
        ("<p:a xmlns:p='u' xmlns:q='u'></q:a>", K::Mismatch),
        ("<a xmlns='u' xmlns='v'/>", K::Duplicate),
        ("<a x='1'x='2'/>", K::Syntax),
        ("<a>&#0;</a>", K::Reference),
        ("<a>&other;</a>", K::Reference),
        ("<!DOCTYPE x><x/>", K::Unsupported),
        ("<:n/>", K::Name),
        ("<r>]]></r>", K::Syntax),
        ("<r/>tail", K::Syntax),
        ("<r>\0</r>", K::Character),
    ] {
        assert_eq!(drain(Reader::new(s.as_bytes())), Err(k), "{s}");
    }
    let mut r = Reader::new(b"<x/>\xff");
    let error = r.next_event().unwrap_err();
    assert_eq!(error.offset, 4);
    assert_eq!(r.next_event().unwrap_err(), error);
}

#[test]
fn enforce_limits() {
    let defaults = Limits::default();
    for (s, limits) in [
        (
            "<a/>",
            Limits {
                bytes: 3,
                ..defaults
            },
        ),
        (
            "<a><b/></a>",
            Limits {
                depth: 1,
                ..defaults
            },
        ),
        (
            "<a><b/></a>",
            Limits {
                elements: 1,
                ..defaults
            },
        ),
        (
            "<a xmlns='x' x='1'/>",
            Limits {
                attributes: 1,
                ..defaults
            },
        ),
        (
            "<a>ab</a>",
            Limits {
                text: 1,
                ..defaults
            },
        ),
        (
            "<a><![CDATA[ab]]></a>",
            Limits {
                text: 1,
                ..defaults
            },
        ),
    ] {
        assert_eq!(
            drain(Reader::with_limits(s.as_bytes(), limits)),
            Err(K::Limit)
        );
    }
}

#[test]
fn writer_preserves_logical_values() {
    let mut buf = Vec::new();
    let mut w = Writer::new(&mut buf);
    w.start(("urn:a&b", "root")).unwrap();
    w.attribute(("urn:a", "x"), "\"\t\r\n").unwrap();
    w.start("child").unwrap();
    w.text("a<>&\r").unwrap();
    w.end().unwrap();
    w.end().unwrap();
    w.finish().unwrap();
    assert_eq!(buf,br#"<n:root xmlns:n="urn:a&amp;b" xmlns:a1="urn:a" a1:x="&quot;&#9;&#13;&#10;"><child>a&lt;&gt;&amp;&#13;</child></n:root>"#);
    let mut r = Reader::new(&buf);
    let Some(Event::Start(e)) = r.next_event().unwrap() else {
        panic!()
    };
    assert_eq!(e.name(), Name::new("urn:a&b", "root"));
    assert_eq!(e.attribute(("urn:a", "x")), Some("\"\t\r\n"));
    drain(r).unwrap();
}

#[test]
fn writer_errors_leave_output_usable() {
    let mut buf = Vec::new();
    let mut w = Writer::new(&mut buf);
    assert!(w.start("bad:name").is_err());
    assert!(w.end().is_err());
    w.start("a").unwrap();
    assert!(w.attribute("xmlns", "u").is_err());
    w.attribute("id", "1").unwrap();
    assert!(w.attribute("id", "2").is_err());
    w.start("b").unwrap();
    w.end().unwrap();
    assert!(w.attribute("late", "").is_err());
    w.end().unwrap();
    assert!(w.start("c").is_err());
    w.finish().unwrap();
    assert_eq!(buf, br#"<a id="1"><b/></a>"#);
}

#[test]
fn cdata_normalizes_line_endings_without_expanding_references() {
    let mut r = Reader::new(b"<r><![CDATA[a\r\nb\r&amp;]]></r>");
    r.next_event().unwrap();
    assert!(matches!(r.next_event(), Ok(Some(Event::CData(t))) if t == "a\nb\n&amp;"));
    drain(r).unwrap();
}

#[test]
fn writer_inherits_only_the_nearest_prefix_binding() {
    let mut bytes = Vec::new();
    let mut writer = Writer::new(&mut bytes);
    writer.start(("a&b", "root")).unwrap();
    writer.start("plain").unwrap();
    writer.start(("a&b", "same")).unwrap();
    writer.end().unwrap();
    writer.start(("other", "shadow")).unwrap();
    writer.start(("a&b", "inner")).unwrap();
    writer.end().unwrap();
    writer.end().unwrap();
    writer.end().unwrap();
    writer.start(("a&b", "last")).unwrap();
    writer.end().unwrap();
    writer.end().unwrap();
    writer.finish().unwrap();
    assert_eq!(bytes,br#"<n:root xmlns:n="a&amp;b"><plain><n:same/><n:shadow xmlns:n="other"><n:inner xmlns:n="a&amp;b"/></n:shadow></plain><n:last/></n:root>"#);
    drain(Reader::new(&bytes)).unwrap();
}

#[test]
fn character_validation_preserves_byte_offsets_at_block_edges() {
    for length in 251..=257 {
        let prefix = format!("<x>{}", "a".repeat(length));
        for c in ('\0'..='\u{1f}').chain(['\u{fffe}', '\u{ffff}']) {
            if matches!(c, '\t' | '\r' | '\n') {
                continue;
            }
            let input = format!("{prefix}{c}</x>");
            let error = Reader::new(input.as_bytes()).next_event().unwrap_err();
            assert_eq!(error.kind, K::Character);
            assert_eq!(error.offset, prefix.len());
        }
        let input = format!("{prefix}\t\r\nΔ\u{feff}\u{fffd}\u{10000}</x>");
        drain(Reader::new(input.as_bytes())).unwrap();
    }
}

#[test]
fn unicode_tokens_resolve_late_declarations_and_reject_bad_names() {
    let xml = "<前:項\t前:値 = '測'\r\n値='x' xmlns:前='u'></前:項 >";
    let mut reader = Reader::new(xml.as_bytes());
    let Some(Event::Start(e)) = reader.next_event().unwrap() else {
        panic!()
    };
    assert_eq!(e.name(), Name::new("u", "項"));
    assert_eq!(e.attribute(("u", "値")), Some("測"));
    assert_eq!(e.attribute("値"), Some("x"));
    drain(reader).unwrap();
    for invalid in [
        "<:項/>",
        "<前:/>",
        "<前:項:次/>",
        "<項 前:='x'/>",
        "<項 :値='x'/>",
    ] {
        assert_eq!(drain(Reader::new(invalid.as_bytes())), Err(K::Name));
    }
}

#[test]
fn empty_namespace_resets_shadow_the_default_until_the_end_tag() {
    let input =
        br#"<r xmlns="outer" xmlns:p="outer"><a xmlns="" id="1" p:id="2"><b/></a><c id="3"/></r>"#;
    let mut reader = Reader::new(input);
    let mut starts = Vec::new();
    while let Some(event) = reader.next_event().unwrap() {
        if let Event::Start(element) = event {
            starts.push(element);
        }
    }
    drop(reader);
    assert_eq!(starts[1].name(), Name::new("", "a"));
    assert_eq!(starts[1].attribute("id"), Some("1"));
    assert_eq!(starts[1].attribute(("outer", "id")), Some("2"));
    assert_eq!(starts[2].name(), Name::new("", "b"));
    assert_eq!(starts[3].name(), Name::new("outer", "c"));
    assert_eq!(starts[3].attribute("id"), Some("3"));
    assert_eq!(
        drain(Reader::new(br#"<r xmlns="" id="a" id="b"/>"#)),
        Err(K::Duplicate)
    );
    assert_eq!(drain(Reader::new(br#"<r xmlns:p=""/>"#)), Err(K::Namespace));
}

#[test]
fn expanded_attribute_identity_and_error_order_across_lookup_thresholds() {
    use std::fmt::Write;

    let limits = Limits {
        attributes: 512,
        ..Limits::default()
    };
    for count in [11, 12, 13, 127, 128, 129, 300] {
        let mut start = String::from("<r p:値='1' p:id='2' q:id='3' id='4'");
        for i in 4..count - 1 {
            write!(start, " a{i}='v'").unwrap();
        }
        let input = format!("{start} q:値='5' xmlns:p='one' xmlns:q='two'/>");
        let mut reader = Reader::with_limits(input.as_bytes(), limits);
        let Some(Event::Start(row)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert_eq!(row.attributes.len(), count);
        assert_eq!(row.attribute(("one", "id")), Some("2"));
        assert_eq!(row.attribute(("two", "id")), Some("3"));
        assert_eq!(row.attribute("id"), Some("4"));
        assert_eq!(row.attributes[count - 1].tag.name(), Name::new("two", "値"));

        for (tail, error) in [
            ("z:値='5' xmlns:z='one'", K::Duplicate),
            ("p:値='5' missing:x='6'", K::Duplicate),
            ("missing:x='5' p:値='6'", K::Namespace),
        ] {
            let input = format!("{start} {tail} xmlns:p='one' xmlns:q='two'/>");
            assert_eq!(
                drain(Reader::with_limits(input.as_bytes(), limits)),
                Err(error)
            );
        }
    }
}

#[test]
fn colliding_attributes_remain_visible_after_fallback() {
    use std::fmt::Write;

    // Every combination of Aa and BB has the same base-31 fingerprint.
    let names: Vec<String> = (0..32)
        .map(|i| {
            (0..5)
                .map(|bit| if i & (1 << bit) == 0 { "Aa" } else { "BB" })
                .collect()
        })
        .collect();
    let mut start = String::from("<r");
    for name in &names {
        write!(start, " {name}='1'").unwrap();
    }
    assert_eq!(drain(Reader::new(format!("{start}/>").as_bytes())), Ok(()));
    for name in &names {
        let input = format!("{start} {name}='2'/>");
        assert_eq!(drain(Reader::new(input.as_bytes())), Err(K::Duplicate));
    }
}

#[test]
fn namespace_aliases_still_conflict_after_probe_limit() {
    use std::fmt::Write;

    // Equal local names and URI suffixes exhaust the twelve index probes.
    let mut start = String::from("<r xmlns:alias='urn:0:tail'");
    for i in 0..13 {
        write!(start, " p{i}:id='v' xmlns:p{i}='urn:{i}:tail'").unwrap();
    }
    assert_eq!(drain(Reader::new(format!("{start}/>").as_bytes())), Ok(()));
    let input = format!("{start} alias:id='v'/>");
    assert_eq!(drain(Reader::new(input.as_bytes())), Err(K::Duplicate));
}

#[test]
fn writer_reuses_attribute_storage_across_growth_and_duplicate_errors() {
    let mut bytes = b"prefix".to_vec();
    let mut writer = Writer::new(&mut bytes);
    writer.start("root").unwrap();
    for width in [16, 17, 32, 65, 512, 1] {
        writer.start("row").unwrap();
        for i in 0..width {
            writer.attribute(format!("a{i:03}").as_str(), "x").unwrap();
        }
        for key in ["a000".to_owned(), format!("a{:03}", width - 1)] {
            let error = writer.attribute(key.as_str(), "bad").unwrap_err();
            assert_eq!(error.kind, K::Duplicate);
        }
        writer.attribute(("urn:a", "値"), "a").unwrap();
        writer.attribute(("urn:b", "値"), "b").unwrap();
        assert_eq!(
            writer.attribute(("urn:a", "値"), "bad").unwrap_err().kind,
            K::Duplicate
        );
        writer.attribute("ok", "&").unwrap();
        writer.end().unwrap();
    }
    writer.end().unwrap();
    writer.finish().unwrap();
    assert!(bytes.starts_with(b"prefix"));
    let mut reader = Reader::with_limits(
        &bytes[6..],
        Limits {
            attributes: 1024,
            ..Limits::default()
        },
    );
    let mut widths = Vec::new();
    while let Some(event) = reader.next_event().unwrap() {
        if let Event::Start(row) = event {
            if row.name().local == "row" {
                assert_eq!(row.attribute(("urn:a", "値")), Some("a"));
                assert_eq!(row.attribute(("urn:b", "値")), Some("b"));
                assert_eq!(row.attribute("ok"), Some("&"));
                widths.push(row.attributes.len() - 3);
            }
        }
    }
    assert_eq!(widths, [16, 17, 32, 65, 512, 1]);
}

#[test]
fn writer_falls_back_when_distinct_namespaces_share_a_local_name() {
    // Exhaust probes both during the initial build and after it succeeds.
    for distinct in [0, 17] {
        let mut bytes = Vec::new();
        let mut writer = Writer::new(&mut bytes);
        writer.start("r").unwrap();
        for i in 0..distinct {
            writer.attribute(format!("a{i:03}").as_str(), "x").unwrap();
        }
        for i in 0..32 {
            writer
                .attribute((format!("urn:{i}").as_str(), "id"), "v")
                .unwrap();
        }
        for i in [0, 12, 16, 31] {
            let err = writer
                .attribute((format!("urn:{i}").as_str(), "id"), "bad")
                .unwrap_err();
            assert_eq!(err.kind, K::Duplicate);
        }
        if distinct > 0 {
            assert_eq!(
                writer.attribute("a000", "bad").unwrap_err().kind,
                K::Duplicate
            );
        }
        writer.attribute("id", "ok").unwrap();
        writer.end().unwrap();
        writer.finish().unwrap();
        assert_eq!(drain(Reader::new(&bytes)), Ok(()));
    }
}

#[test]
fn writer_validates_namespace_characters_before_changing_output() {
    for len in [0, 254, 255, 256, 511] {
        let prefix = "a".repeat(len);
        let valid = format!("{prefix}\u{fffd}&𝄞");
        let mut bytes = Vec::new();
        let mut writer = Writer::new(&mut bytes);
        for invalid in ['\0', '\u{b}', '\u{1f}', '\u{fffe}', '\u{ffff}'] {
            let uri = format!("{prefix}{invalid}");
            let err = writer.start((uri.as_str(), "r")).unwrap_err();
            assert_eq!((err.kind, err.offset), (K::Namespace, 0));
        }
        writer.start("r").unwrap();
        let bad = format!("{prefix}\u{ffff}");
        let err = writer.attribute((bad.as_str(), "id"), "bad").unwrap_err();
        assert_eq!((err.kind, err.offset), (K::Namespace, 2));
        writer.attribute((valid.as_str(), "id"), "ok").unwrap();
        writer.end().unwrap();
        writer.finish().unwrap();
        let mut reader = Reader::new(&bytes);
        let Some(Event::Start(root)) = reader.next_event().unwrap() else {
            panic!()
        };
        assert_eq!(root.attribute((valid.as_str(), "id")), Some("ok"));
        drain(reader).unwrap();
    }
}

#[test]
fn document_children_skip_entire_subtrees() {
    let source = br#"<r><a><b><c/></b><d>hi</d></a><e/><f xmlns="u">a&amp;<![CDATA[b]]><!--c-->d</f><g></g></r>"#;
    let doc = xml::Document::parse(source).unwrap();
    let root = doc.root();
    assert!(root.text().is_err());
    assert_eq!(
        root.children().map(|c| c.name().local).collect::<Vec<_>>(),
        ["a", "e", "f", "g"]
    );
    let a = root.child("a").unwrap();
    assert_eq!(a.children().count(), 2);
    assert!(a.child("b").unwrap().child("c").is_ok());
    assert_eq!(a.child("d").unwrap().text().unwrap(), "hi");
    assert_eq!(root.child(("u", "f")).unwrap().text().unwrap(), "a&bd");
    assert_eq!(root.child("g").unwrap().text().unwrap(), "");
    for invalid in ["<r>text</r><s/>", "<r>text</r>tail", "<r><a>x</a></b>"] {
        assert!(xml::Document::parse(invalid.as_bytes()).is_err());
    }
}

#[test]
fn bulk_text_and_attributes_preserve_special_bytes_across_blocks() {
    for n in [30, 31, 32, 33, 254, 255, 256, 257, 511] {
        let prefix = "a".repeat(n);
        for special in ["&", "<", ">", "\r", "\n", "\t", "\"", "]]>", "測"] {
            let value = format!("{prefix}{special}é");
            let mut bytes = Vec::new();
            let mut w = Writer::new(&mut bytes);
            w.start("r").unwrap();
            w.attribute("a", &value).unwrap();
            w.text(&value).unwrap();
            w.end().unwrap();
            w.finish().unwrap();
            let doc = xml::Document::parse(&bytes).unwrap();
            assert_eq!(doc.root().attribute("a").unwrap(), value);
            assert_eq!(doc.root().text().unwrap(), value);
        }
        for bad in ["]]>", "&bad;", "\0", "\u{ffff}"] {
            let input = format!("<r>{prefix}{bad}</r>");
            assert!(xml::Document::parse(input.as_bytes()).is_err());
        }
    }
}

#[test]
fn named_references_require_an_exact_terminator() {
    let doc = xml::Document::parse(b"<r>&quot;&apos;&amp;&lt;&gt;&#65;&#x41;</r>").unwrap();
    assert_eq!(doc.root().text().unwrap(), "\"'&<>AA");
    for name in ["amp", "lt", "gt", "quot", "apos"] {
        for tail in ["", "x;", " ;"] {
            let input = format!("<r>&{name}{tail}</r>");
            assert_eq!(drain(Reader::new(input.as_bytes())), Err(K::Reference));
        }
    }
}
