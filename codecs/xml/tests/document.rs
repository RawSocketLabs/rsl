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
        for c in ['\0', '\u{b}', '\u{1f}', '\u{fffe}', '\u{ffff}'] {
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
