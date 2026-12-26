//! Wire fixtures for lexical, repeated and wrapped collections.
#![cfg(feature = "derive")]
use xml::xml;

#[xml]
#[derive(Debug, PartialEq)]
struct Data {
    #[xml(attribute, list(separator = ","))]
    ports: Vec<u16>,
    #[xml(list)]
    values: Vec<i16>,
    #[xml(base64, max = 5)]
    payload: Vec<u8>,
    #[xml(hex)]
    code: [u8; 3],
    raw: [u8; 2],
}

#[test]
fn representations() {
    let input=br#"<Data ports="80,443"><values> -1&#9;2  3 </values><payload>Zm9v YmE=</payload><code>00ffAb</code><raw>1</raw><raw>2</raw></Data>"#;
    let d = Data::decode_exact(input).unwrap();
    assert_eq!(
        d,
        Data {
            ports: vec![80, 443],
            values: vec![-1, 2, 3],
            payload: b"fooba".to_vec(),
            code: [0, 255, 171],
            raw: [1, 2]
        }
    );
    assert_eq!(
        d.to_xml().unwrap(),
        r#"<Data ports="80,443"><values>-1 2 3</values><payload>Zm9vYmE=</payload><code>00FFAB</code><raw>1</raw><raw>2</raw></Data>"#
    );
}

#[xml]
#[derive(Debug, PartialEq)]
struct Groups {
    #[xml(list, chunk_size = 2, max = 5)]
    x: Vec<u8>,
    #[xml(list(separator = ","), chunks = 3)]
    y: Vec<u8>,
}

#[test]
fn group_shapes() {
    let value = Groups {
        x: vec![1, 2, 3, 4, 5],
        y: vec![1, 2, 3, 4, 5, 6, 7],
    };
    let xml = "<Groups><x>1 2</x><x>3 4</x><x>5</x><y>1,2,3</y><y>4,5</y><y>6,7</y></Groups>";
    assert_eq!(value.to_xml().unwrap(), xml);
    assert_eq!(Groups::decode_exact(xml.as_bytes()).unwrap(), value);
    for s in [
        "<y>1</y><y>2</y>",
        "<y>1</y><y>2</y><y>3</y><y>4</y>",
        "<y>1</y><y>2,3</y><y>4</y>",
        "<y>1,2,3</y><y>4</y><y>5</y>",
        "<x>1</x><x>2</x><y>1</y><y>2</y><y>3</y>",
        "<x>1 2 3</x><y>1</y><y>2</y><y>3</y>",
    ] {
        assert!(
            Groups::decode_exact(format!("<Groups>{s}</Groups>").as_bytes()).is_err(),
            "{s}"
        );
    }
    assert!(Groups::builder().y(vec![1, 2]).build().is_err());
    assert!(
        Groups {
            x: vec![],
            y: vec![1]
        }
        .to_bytes()
        .is_err()
    );
}

#[xml]
#[derive(Debug, PartialEq)]
struct Wrapper {
    #[xml(wrapped, item = "Port", max = 2)]
    ports: Option<Vec<u16>>,
    #[xml(len = 2)]
    x: Vec<u8>,
}

#[test]
fn absent_empty_and_bounds() {
    for ports in [None, Some(vec![]), Some(vec![80, 443])] {
        let w = Wrapper {
            ports,
            x: vec![4, 5],
        };
        let bytes = w.to_bytes().unwrap();
        assert_eq!(Wrapper::decode_exact(&bytes).unwrap(), w);
    }
    assert!(Wrapper::builder().x(vec![1]).build().is_err());
    assert!(Wrapper::decode_exact(b"<Wrapper><x>1</x><x>2</x><x>3</x></Wrapper>").is_err());
    assert!(Wrapper::decode_exact(b"<Wrapper><x>1</x></Wrapper>").is_err());
    assert!(Wrapper::decode_exact(b"<Wrapper><ports><Port>1</Port><Port>2</Port><Port>3</Port></ports><x>1</x><x>2</x></Wrapper>").is_err());
}

#[xml]
struct Names<'a> {
    #[xml(text, list(separator = "::"))]
    values: Vec<&'a str>,
}
#[test]
fn delimiter_and_borrow() {
    let n = Names::decode_exact(b"<Names>a::b</Names>").unwrap();
    assert_eq!(n.values, ["a", "b"]);
    for values in [vec!["a::b"], vec!["a:", "b"], vec![""]] {
        assert!(Names { values }.to_bytes().is_err());
    }
    assert!(Names::decode_exact(b"<Names>a::::b</Names>").is_err());
}

#[xml]
struct Binary {
    #[xml(attribute, base64, max = 2)]
    b: Vec<u8>,
    #[xml(text, hex)]
    h: Vec<u8>,
}

#[test]
fn binary_errors() {
    for s in [
        r#"<Binary b="Zg==">+1</Binary>"#,
        r#"<Binary b="Zg==">abc</Binary>"#,
        r#"<Binary b="Zm9v"/>"#,
        r#"<Binary b="AAAA===="/>"#,
        r#"<Binary b="Zh=="/>"#,
    ] {
        assert!(Binary::decode_exact(s.as_bytes()).is_err(), "{s}");
    }
    let b = Binary::decode_exact(br#"<Binary b="Zg==">fe</Binary>"#).unwrap();
    assert_eq!(b.b, b"f");
    assert_eq!(b.h, [254]);
}

#[test]
fn arrays_and_skipped_values() {
    #[xml]
    struct Empty<T> {
        empty: [u8; 0],
        #[xml(skip)]
        cache: [T; 1],
    }
    #[xml]
    struct Checked {
        #[xml(write_only,min=1,skip_if=Vec::is_empty)]
        required: Vec<u8>,
    }
    let empty = Empty::<u8>::builder().empty([]).build().unwrap();
    let value = Empty::<u8>::decode_exact(&empty.to_bytes().unwrap()).unwrap();
    assert_eq!(value.cache, [0]);
    assert!(Checked::decode_exact(b"<Checked/>").is_err());
    assert!(Checked { required: vec![] }.to_bytes().is_err());
}

#[test]
fn fixed_and_optional_binary() {
    #[xml]
    struct Bytes {
        #[xml(base64)]
        payload: Option<[u8; 2]>,
    }
    assert!(Bytes::decode_exact(b"<Bytes/>").unwrap().payload.is_none());
    let bytes = Bytes::decode_exact(b"<Bytes><payload>AQI=</payload></Bytes>").unwrap();
    assert_eq!(bytes.payload, Some([1, 2]));
    assert!(Bytes::decode_exact(b"<Bytes><payload>AQ==</payload></Bytes>").is_err());
}

#[test]
fn bulk_binary_validation_and_wrapped_base64() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Payload {
        #[xml(hex, max = 256)]
        code: Vec<u8>,
        #[xml(base64, max = 256)]
        data: Vec<u8>,
    }
    let code = (0..=255).collect::<Vec<u8>>();
    let payload = Payload {
        data: code.clone(),
        code,
    };
    let wire = payload.to_xml().unwrap();
    let (hex, tail) = wire.split_once("</code>").unwrap();
    let wrapped = format!(
        "<Payload><code>{}</code>{}",
        hex.trim_start_matches("<Payload><code>").to_lowercase(),
        tail.replace("AAEC", "AA\r\n\t EC")
    );
    assert_eq!(Payload::decode_exact(wrapped.as_bytes()).unwrap(), payload);
    for pos in [0, 31, 32, 255, 256, 511] {
        let mut invalid = wire.clone().into_bytes();
        invalid["<Payload><code>".len() + pos] = b'G';
        assert!(Payload::decode_exact(&invalid).is_err());
    }
    for extra in ["0", "AA"] {
        assert!(Payload::decode_exact(format!("{hex}{extra}</code>{tail}").as_bytes()).is_err());
    }
}

#[test]
fn base64_wraps_only_at_xml_whitespace_across_scan_blocks() {
    #[xml]
    struct Block {
        #[xml(text, base64, max = 193)]
        data: Vec<u8>,
    }
    let encoded = format!("{}Zg==", "YWFh".repeat(64));
    for pos in 254..=258 {
        let (left, right) = encoded.split_at(pos);
        for gap in [
            "", " ", "\r\n", "\t", "&#13;", "\u{a0}", "\u{2003}", "\x1f", "AA",
        ] {
            let wire = format!("<Block>{left}{gap}{right}</Block>");
            let value = Block::decode_exact(wire.as_bytes());
            if matches!(gap, "" | " " | "\r\n" | "\t" | "&#13;") {
                let bytes = value.unwrap().data;
                assert_eq!(&bytes[..192], &[b'a'; 192]);
                assert_eq!(&bytes[192..], b"f");
            } else {
                assert!(value.is_err(), "{pos} {gap:?}");
            }
        }
    }
}

#[test]
fn grouped_list_reuses_storage_without_leaking_previous_content() {
    #[xml]
    #[derive(Debug, PartialEq)]
    struct Labels {
        #[xml(list(separator = "::"), chunk_size = 2)]
        label: Vec<String>,
    }
    let mut labels = Labels {
        label: vec!["測&<".repeat(256), "two".into(), "end".into()],
    };
    let wire = labels.to_xml().unwrap();
    assert!(wire.ends_with("::two</label><label>end</label></Labels>"));
    assert_eq!(Labels::decode_exact(wire.as_bytes()).unwrap(), labels);
    labels.label[2] = "bad::value".into();
    assert!(labels.to_xml().is_err());
}

#[test]
fn whitespace_lists_split_only_on_xml_whitespace() {
    #[xml]
    struct Words {
        #[xml(text, list)]
        words: Vec<String>,
    }
    for input in [
        "<Words>  測定\t\nA\u{a0}B  📡</Words>",
        "<Words>&#xD;測定&#9;A\u{a0}B&#10;📡  </Words>",
    ] {
        let decoded = Words::decode_exact(input.as_bytes()).unwrap();
        assert_eq!(decoded.words, ["測定", "A\u{a0}B", "📡"]);
        assert_eq!(decoded.to_xml().unwrap(), "<Words>測定 A\u{a0}B 📡</Words>");
    }
}
