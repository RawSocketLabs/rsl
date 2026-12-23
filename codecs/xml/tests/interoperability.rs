//! Application-level fixtures with wire spellings independent of the encoder.
use xml::{Document, Event, Reader};

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

#[test]
fn atom_feed_default_namespace_and_relative_links() {
    const ATOM: &str = "http://www.w3.org/2005/Atom";
    let input = br#"<?xml version="1.0" encoding="utf-8"?>
        <?xml-stylesheet type="text/xsl" href="feed.xsl"?>
        <feed xmlns="http://www.w3.org/2005/Atom" xml:base="https://example.org/">
          <title>Research &amp; Development</title>
          <entry><id>urn:1</id><link href="post?a=1&amp;b=2"/></entry>
          <entry><id>urn:2</id><title type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml">Two</div></title></entry>
        </feed><!-- generated -->"#;
    let doc = Document::parse(input).unwrap();
    let feed = doc.root();
    assert_eq!(
        feed.attribute((XML_NS, "base")).unwrap(),
        "https://example.org/"
    );
    let mut entries = feed.children_named((ATOM, "entry"));
    let first = entries.next().unwrap();
    let link = first.child((ATOM, "link")).unwrap();
    assert_eq!(link.attribute("href").unwrap(), "post?a=1&b=2");
    assert!(link.find_attribute((ATOM, "href")).is_none());
    let title = entries.next().unwrap().child((ATOM, "title")).unwrap();
    assert_eq!(
        title
            .child(("http://www.w3.org/1999/xhtml", "div"))
            .unwrap()
            .text()
            .unwrap(),
        "Two"
    );
    assert!(title.text().is_err());
    assert!(entries.next().is_none());
}

#[test]
fn webdav_multistatus_distinguishes_missing_properties_from_empty_ones() {
    let input = br#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/a%20b</D:href>
      <D:propstat><D:prop><D:displayname/><D:getetag>"a&amp;b"</D:getetag></D:prop>
        <D:status>HTTP/1.1 200 OK</D:status></D:propstat>
      <propstat xmlns="DAV:"><prop><getcontentlength/></prop><status>HTTP/1.1 404 Not Found</status></propstat>
    </D:response></D:multistatus>"#;
    let doc = Document::parse(input).unwrap();
    let response = doc.root().child(("DAV:", "response")).unwrap();
    assert_eq!(
        response.child(("DAV:", "href")).unwrap().text().unwrap(),
        "/a%20b"
    );
    let mut groups = response.children_named(("DAV:", "propstat"));
    let ok = groups.next().unwrap().child(("DAV:", "prop")).unwrap();
    assert_eq!(
        ok.child(("DAV:", "displayname")).unwrap().text().unwrap(),
        ""
    );
    assert_eq!(
        ok.child(("DAV:", "getetag")).unwrap().text().unwrap(),
        "\"a&b\""
    );
    assert!(ok.find_child(("DAV:", "getcontentlength")).is_none());
    assert_eq!(
        groups
            .next()
            .unwrap()
            .child(("DAV:", "status"))
            .unwrap()
            .text()
            .unwrap(),
        "HTTP/1.1 404 Not Found"
    );
}

#[test]
fn wordprocessingml_runs_preserve_significant_whitespace() {
    let bytes =
        br#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:r>
      <w:t xml:space="preserve"> A </w:t><w:tab/><w:t>B&#xA;C</w:t></w:r></w:p>"#;
    let mut reader = Reader::new(bytes);
    let word = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let mut text = String::new();
    let mut inside = false;
    while let Some(event) = reader.next_event().unwrap() {
        match event {
            Event::Start(e) if e.name() == (word, "t").into() => {
                inside = true;
                if text.is_empty() {
                    assert_eq!(e.attribute((XML_NS, "space")), Some("preserve"));
                }
            }
            Event::End(e) if e.name() == (word, "t").into() => inside = false,
            Event::Start(e) if e.name() == (word, "tab").into() => text.push('\t'),
            Event::Text(t) if inside => text.push_str(&t),
            _ => (),
        }
    }
    assert_eq!(text, " A \tB\nC");
}

#[test]
fn svg_namespace_aliases_and_legacy_xlink() {
    let input = br##"<svg xmlns="http://www.w3.org/2000/svg"><use href="#new" old:href="#legacy" xmlns:old="http://www.w3.org/1999/xlink"/></svg>"##;
    let doc = Document::parse(input).unwrap();
    let node = doc
        .root()
        .child(("http://www.w3.org/2000/svg", "use"))
        .unwrap();
    assert_eq!(node.attribute("href").unwrap(), "#new");
    assert_eq!(
        node.attribute(("http://www.w3.org/1999/xlink", "href"))
            .unwrap(),
        "#legacy"
    );
}

#[test]
fn rss_embedded_html_is_data_even_when_it_looks_like_xml() {
    let input = br#"<rss version="2.0"><channel><item><description><![CDATA[<p>AT&T&nbsp;]]><!--split--><![CDATA[</p>]]>&#x1F4E1;</description></item></channel></rss>"#;
    let doc = Document::parse(input).unwrap();
    let desc = doc
        .root()
        .child("channel")
        .unwrap()
        .child("item")
        .unwrap()
        .child("description")
        .unwrap();
    assert_eq!(desc.text().unwrap(), "<p>AT&T&nbsp;</p>📡");
    assert_eq!(desc.children().count(), 0);
    assert!(Document::parse(b"<description>&nbsp;</description>").is_err());
}

#[test]
fn line_endings_normalize_before_character_references() {
    let input =
        b"<x a='A\r\nB\rC\tD&#13;&#10;&#9;'>A\r\nB\rC\tD&#13;&#10;&#9;<![CDATA[\r\nZ]]></x>";
    let doc = Document::parse(input).unwrap();
    assert_eq!(doc.root().attribute("a").unwrap(), "A B C D\r\n\t");
    assert_eq!(doc.root().text().unwrap(), "A\nB\nC\tD\r\n\t\nZ");
}

#[cfg(feature = "derive")]
mod typed {
    use super::XML_NS;
    use xml::{Case, Decoder, Document, Fidelity, Nullable, xml};

    const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
    const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";

    #[xml(ns=SOAP,rename_all=Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct Envelope<T> {
        #[xml(wrapped)]
        body: T,
    }

    #[xml(ns=DEVICE,rename_all=Case::Pascal)]
    #[derive(Debug, PartialEq)]
    struct GetDeviceInformationResponse {
        manufacturer: String,
        model: String,
        firmware_version: String,
        serial_number: String,
        hardware_id: String,
    }

    type Reply = Envelope<GetDeviceInformationResponse>;
    const RESPONSE: &str = "<?xml version='1.0'?>\r\n<s:Envelope xmlns:s='http://www.w3.org/2003/05/soap-envelope'>
        <s:Body><GetDeviceInformationResponse xmlns='http://www.onvif.org/ver10/device/wsdl'>
        <Manufacturer>A &amp; B</Manufacturer><Model>測定器 📡</Model>
        <FirmwareVersion>1.02</FirmwareVersion><SerialNumber>0007</SerialNumber>
        <HardwareId><![CDATA[board<2>]]></HardwareId></GetDeviceInformationResponse></s:Body></s:Envelope>";

    #[test]
    fn onvif_response_at_every_transport_split() {
        let expected = Envelope {
            body: GetDeviceInformationResponse {
                manufacturer: "A & B".into(),
                model: "測定器 📡".into(),
                firmware_version: "1.02".into(),
                serial_number: "0007".into(),
                hardware_id: "board<2>".into(),
            },
        };
        let bytes = RESPONSE.as_bytes();
        assert_eq!(Reply::decode_exact(bytes).unwrap(), expected);
        for split in 0..bytes.len() {
            let mut stream = Decoder::default().stream();
            stream.receive(&bytes[..split]).unwrap();
            assert!(stream.next_owned::<Reply>().unwrap().is_none(), "{split}");
            stream.receive(&bytes[split..]).unwrap();
            assert_eq!(
                stream.next_owned::<Reply>().unwrap().unwrap(),
                expected,
                "{split}"
            );
            stream.finish().unwrap();
        }
        let renamed = RESPONSE
            .replace("xmlns:s=", "xmlns:env=")
            .replace("s:Envelope", "env:Envelope")
            .replace("s:Body", "env:Body");
        assert_eq!(Reply::decode_exact(renamed.as_bytes()).unwrap(), expected);
        for invalid in [
            RESPONSE.replace(SOAP, "http://schemas.xmlsoap.org/soap/envelope/"),
            RESPONSE.replace(DEVICE, "urn:unrelated"),
            RESPONSE.replace("<Model>", "<Model>first</Model><Model>"),
            RESPONSE.replace("<SerialNumber>0007</SerialNumber>", ""),
        ] {
            assert!(
                Reply::decode_exact(invalid.as_bytes()).is_err(),
                "{invalid}"
            );
        }
    }

    #[xml(ns=SOAP,rename_all=Case::Pascal)]
    struct Fault {
        code: Code,
        reason: Reason,
    }
    #[xml(ns=SOAP,rename_all=Case::Pascal)]
    struct Code {
        value: String,
    }
    #[xml(ns=SOAP,rename_all=Case::Pascal)]
    struct Reason {
        text: Vec<Translation>,
    }
    #[xml]
    struct Translation {
        #[xml(attribute,ns=XML_NS)]
        lang: String,
        #[xml(text)]
        message: String,
    }

    #[test]
    fn multilingual_soap_fault_with_qname_text() {
        let input = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">
          <env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code>
          <env:Reason><env:Text xml:lang="en">Busy</env:Text><env:Text xml:lang="fr">Occupé</env:Text></env:Reason>
          </env:Fault></env:Body></env:Envelope>"#;
        // The code is lexical text. Exact capture keeps its prefix binding in scope.
        let fault = Envelope::<Fault>::decoder()
            .fidelity(Fidelity::Exact)
            .capture_exact(input.as_bytes())
            .unwrap();
        assert_eq!(fault.body.code.value, "env:Receiver");
        let texts = &fault.body.reason.text;
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[1].lang, "fr");
        assert_eq!(texts[1].message, "Occupé");
        assert_eq!(fault.to_bytes().unwrap(), input.as_bytes());
        let value = fault.into_inner();
        let rebound = xml::Encoder::new()
            .root_prefix(SOAP, "env")
            .unwrap()
            .to_xml(&value)
            .unwrap();
        assert!(rebound.contains(&format!("xmlns:env=\"{SOAP}\"")));
        assert!(rebound.contains(">env:Receiver<"));
    }

    #[xml(name = "row", ns = "urn:export")]
    struct Row {
        #[xml(attribute)]
        id: u32,
        note: Option<Nullable<String>>,
        #[xml(base64)]
        payload: Vec<u8>,
    }

    #[test]
    fn database_export_distinguishes_missing_nil_empty_and_unqualified_nil() {
        for (note, expected) in [
            ("", None),
            ("<note x:nil='1'/>", Some(Nullable::Nil)),
            ("<note/>", Some(Nullable::Value(String::new()))),
            (
                "<note nil='true'>present</note>",
                Some(Nullable::Value("present".into())),
            ),
        ] {
            let input = format!(
                "<row xmlns='urn:export' id='42' xmlns:x='{}'>{note}<payload>AAEC\r\n /w==</payload></row>",
                xml::XSI
            );
            let row = Row::decode_exact(input.as_bytes()).unwrap();
            assert_eq!(row.id, 42);
            assert_eq!(row.note, expected);
            assert_eq!(row.payload, [0, 1, 2, 255]);
            assert_eq!(
                Row::decode_exact(&row.to_bytes().unwrap()).unwrap().note,
                expected
            );
        }
    }

    #[xml]
    struct Label(String);

    #[test]
    fn malformed_complete_documents_fail_across_decoding_paths() {
        for input in [
            "<Label>&#0;</Label>",
            "<Label>&#xD800;</Label>",
            "<Label>&#x110000;</Label>",
            "<Label>&#X41;</Label>",
            "<Label>&amp</Label>",
            "<Label>]]></Label>",
            "<Label><!--a--b--></Label>",
            "<Label><?XmL info?></Label>",
            "<Label xmlns:a='u' xmlns:b='u' a:k='1' b:k='2'/>",
            "<Label xmlns:xml='urn:alias'/>",
            "<Label xmlns:p=''/>",
            "<Label a='x'y='z'/>",
            "<Label><a xmlns='u'></a:bad></Label>",
            "<!DOCTYPE Label [<!ENTITY v 'value'>]><Label>&v;</Label>",
        ] {
            let bytes = input.as_bytes();
            assert!(Document::parse(bytes).is_err(), "{input}");
            assert!(Label::decode_exact(bytes).is_err(), "{input}");
            assert!(Label::decode_prefix(bytes).is_err(), "{input}");
            let mut stream = Decoder::default().stream();
            stream.receive(bytes).unwrap();
            let err = stream.peek::<Label>().err().expect(input);
            assert_eq!(stream.remaining(), bytes);
            assert_eq!(stream.receive(b"more"), Err(err));
        }
    }
}

#[test]
fn unicode_names_are_compared_without_case_folding_or_normalization() {
    let input = "<r xmlns:p='urn:a' xmlns:q='urn:A' p:id='1' q:id='2'><é/><e\u{301}/><É/><𐀀/></r>";
    let doc = Document::parse(input.as_bytes()).unwrap();
    let root = doc.root();
    assert_eq!(root.attribute(("urn:a", "id")).unwrap(), "1");
    assert_eq!(root.attribute(("urn:A", "id")).unwrap(), "2");
    let names = root.children().map(|n| n.name().local).collect::<Vec<_>>();
    assert_eq!(names, ["é", "e\u{301}", "É", "𐀀"]);
    for input in ["<\u{301}e/>", "<\u{f0000}/>", "<a:b:c xmlns:a='u'/>"] {
        assert!(Document::parse(input.as_bytes()).is_err());
    }
}

#[test]
fn malformed_utf8_reports_the_first_bad_byte_after_multibyte_text() {
    let prefix = "<r>測📡".as_bytes();
    for bad in [
        &[0x80][..],
        &[0xc0, 0xaf],
        &[0xe0, 0x80, 0xaf],
        &[0xed, 0xa0, 0x80],
        &[0xf4, 0x90, 0x80, 0x80],
        &[0xf0, 0x9f, 0x93],
    ] {
        let bytes = [prefix, bad, b"</r>"].concat();
        let mut reader = Reader::new(&bytes);
        let err = reader.next_event().unwrap_err();
        assert_eq!(err.kind, xml::ErrorKind::Character);
        assert_eq!(err.offset, prefix.len());
        assert_eq!(reader.next_event().unwrap_err(), err);
        assert!(Document::parse(&bytes).is_err());
    }
}

#[test]
fn xml_declaration_is_only_allowed_at_the_document_start() {
    for before in ["", "\u{feff}"] {
        for after in [" ", "\r", "\n", "\t"] {
            let input = format!(
                "{before}<?xml version='1.0' encoding='UTF-8' standalone='yes'?>{after}<r/>"
            );
            let doc = Document::parse(input.as_bytes()).unwrap();
            assert_eq!(doc.root().name().local, "r");
        }
    }
    for input in [
        " <?xml version='1.0'?><r/>",
        "<!--c--><?xml version='1.0'?><r/>",
        "<?xml version='1.1'?><r/>",
        "<?xml version='1.0' encoding='UTF-16'?><r/>",
        "<?xml version='1.0' standalone='yes' encoding='UTF-8'?><r/>",
        "<?xml version='1.0'?><?xml version='1.0'?><r/>",
    ] {
        assert!(Document::parse(input.as_bytes()).is_err(), "{input}");
    }
}
