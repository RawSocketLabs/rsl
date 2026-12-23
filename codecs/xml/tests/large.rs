//! Multi-megabyte fixtures also exercise the last record and document limits.
use xml::{DecodeError, Document, ErrorKind, Limits};

#[cfg(feature = "derive")]
#[path = "../examples/large_inventory.rs"]
mod inventory;

#[cfg(feature = "derive")]
#[test]
fn warehouse_export() {
    inventory::main().unwrap();
}

#[test]
fn large_documents_check_the_last_element_and_trailing_input() {
    let mut body = format!(
        "<feed>{}<end/></feed>",
        "<entry>測定 &amp; status</entry>".repeat(99_998)
    );
    assert!(body.len() > 3_000_000);
    let limits = Limits::default();
    let doc = Document::with_limits(body.as_bytes(), limits).unwrap();
    assert_eq!(doc.root().children().count(), 99_999);
    assert_eq!(doc.root().children().last().unwrap().name().local, "end");
    drop(doc);
    for bounds in [
        Limits {
            bytes: body.len() - 1,
            ..limits
        },
        Limits {
            elements: 99_999,
            ..limits
        },
    ] {
        assert!(
            matches!(Document::with_limits(body.as_bytes(), bounds), Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Limit)
        );
    }
    body.push_str("<second/>");
    assert!(Document::parse(body.as_bytes()).is_err());
}

#[test]
fn sparse_references_keep_unicode_boundaries_normalization_and_errors() {
    for len in [127, 128, 129, 255, 256, 257, 4095] {
        let first = "a".repeat(512);
        let middle = format!("{}📡測", "b".repeat(len));
        let last = "z".repeat(4096);
        let text = format!("{first}&amp;{middle}\r\n&#x9;{last}");
        let wire = format!("<r a='{text}'>{text}</r>");
        let doc = Document::parse(wire.as_bytes()).unwrap();
        assert_eq!(
            doc.root().text().unwrap(),
            format!("{first}&{middle}\n\t{last}")
        );
        assert_eq!(
            doc.root().attribute("a").unwrap(),
            format!("{first}&{middle} \t{last}")
        );
        let burst = format!("<r>{first}{}end</r>", "&lt;&#x26;&gt;".repeat(4096));
        assert_eq!(
            Document::parse(burst.as_bytes())
                .unwrap()
                .root()
                .text()
                .unwrap(),
            format!("{first}{}end", "<&>".repeat(4096))
        );
        let bad = format!("<r>{text}&amp;&#x26;&bogus;</r>");
        assert!(
            matches!(Document::parse(bad.as_bytes()), Err(DecodeError::Xml(e)) if e.kind == ErrorKind::Reference)
        );
    }
}

#[test]
fn wide_attributes_resolve_shadowing_collisions_and_distant_bindings() {
    use std::fmt::Write;
    let mut open = String::from("<r xmlns:old='urn:old' xmlns:alias='urn:0'");
    for i in 0..150 {
        if i == 75 {
            open.push_str("><branch");
        }
        write!(open, " xmlns:p{i}commonsuffix='urn:{i}'").unwrap();
    }
    open.push('>');
    let mut row = String::from("<row old:key='head'");
    for i in 0..32 {
        write!(row, " p{i}commonsuffix:id='{i}'").unwrap();
    }
    row.push_str(" old:id='far' xml:lang='en'");

    // Force a collision on the first pair as well as after an unrelated prefix.
    let collisions = row.replace(" old:key='head'", "");
    let input = format!("{open}{collisions}/></branch></r>");
    let doc = Document::parse(input.as_bytes()).unwrap();
    let first = doc.root().child("branch").unwrap().child("row").unwrap();
    assert_eq!(first.attribute(("urn:1", "id")).unwrap(), "1");

    let wire = format!("{open}{row} xmlns:p0commonsuffix='urn:local'/>{row}/></branch></r>");
    let doc = Document::parse(wire.as_bytes()).unwrap();
    let mut rows = doc.root().child("branch").unwrap().children();
    for ns in ["urn:local", "urn:0"] {
        let node = rows.next().unwrap();
        assert_eq!(node.attribute((ns, "id")).unwrap(), "0");
        assert_eq!(node.attribute(("urn:old", "id")).unwrap(), "far");
        assert_eq!(node.attribute(("urn:31", "id")).unwrap(), "31");
        assert_eq!(
            node.attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
                .unwrap(),
            "en"
        );
    }
    for (extra, kind) in [
        ("alias:id='duplicate'", ErrorKind::Duplicate),
        ("absent:id='no'", ErrorKind::Namespace),
    ] {
        let bad = format!("{open}{row} {extra}/></branch></r>");
        assert!(
            matches!(Document::parse(bad.as_bytes()), Err(DecodeError::Xml(e)) if e.kind == kind)
        );
    }
}
