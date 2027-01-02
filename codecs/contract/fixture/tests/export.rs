//! Compare compiled descriptors against actual reader and writer behavior.
use contract_fixture::{Event, Target, TargetContract, catalog};
use published::schema::{Kind, Representation, Schema};
use wire::json::{self, ErrorKind};

#[test]
fn exported_event_matches_wire_behavior() {
    let [event, delay, local, ..] = catalog();
    assert_eq!((event.name, event.version), ("Event", 1));
    let root = event.graph.root();
    let [Representation::Json(fields)] = event.covered else {
        panic!("expected one JSON mapping")
    };
    assert_eq!(fields.len(), 2);
    let id = root.field(fields[0].field).unwrap();
    assert_eq!(id.id(), Some(1));
    assert_eq!(id.ty().kind(), Kind::Unsigned(64));
    assert_eq!((fields[0].key, fields[0].default), ("id", None));
    assert_eq!(root.field(fields[1].field).unwrap().id(), Some(2));
    let value = json::decode::<Event>(br#"{"id":7,"extra":true}"#).unwrap();
    assert_eq!(
        value,
        Event {
            event_id: 7,
            retries: 3
        }
    );
    assert_eq!(fields[1].default, Some(u128::from(value.retries)));
    assert_eq!(json::encode(&value).unwrap(), br#"{"id":7,"retries":3}"#);
    assert_eq!(
        json::decode::<Event>(br#"{"event_id":7}"#)
            .unwrap_err()
            .kind,
        ErrorKind::MissingField("id")
    );
    assert!(json::decode::<Event>(br#"{"id":7,"retries":null}"#).is_err());
    assert!(json::decode::<Event>(br#"{"id":7,"extra":{"x":1,"x":2}}"#).is_err());
    assert_eq!((delay.name, delay.version), ("Interval", 2));
    assert!(delay.covered.is_empty());
    assert!(delay.graph.root().representations().is_empty());
    assert_eq!(
        delay.graph.root().field("duration").unwrap().unit(),
        Some("ms")
    );
    assert!(local.covered.is_empty());
    assert_eq!(local.graph.root().representations().len(), 1);
    assert_eq!(Event::schema().root().representations().len(), 1);
}

#[test]
fn invalid_publications() {
    trybuild::TestCases::new().compile_fail("tests/ui/*.rs");
}

#[test]
fn concrete_uses_and_recursion() {
    use contract_fixture::{AlertEvent, ArchivedBatch, BatchEvent};
    #[derive(Schema)]
    struct Uses {
        first: BatchEvent,
        second: AlertEvent,
        archived: ArchivedBatch,
    }
    let data = br#"{"source":{"id":7},"payload":{"children":[],"count":0}}"#;
    let uses = Uses {
        first: json::decode(data).unwrap(),
        second: json::decode(br#"{"source":{"id":1},"payload":9}"#).unwrap(),
        archived: json::decode(data).unwrap(),
    };
    assert_eq!(json::encode(&uses.first).unwrap(), data);
    assert_eq!(uses.second.payload, 9);
    assert_eq!(uses.archived.payload.count, 0);
    let graph = Uses::schema();
    let root = graph.root();
    let batch = root.field("first").unwrap().ty();
    let alert = root.field("second").unwrap().ty();
    assert_ne!(batch.id(), alert.id());
    assert_eq!(batch.definition().id(), alert.definition().id());
    assert_eq!(root.field("archived").unwrap().ty().id(), batch.id());
    let payload = batch.arguments().next().unwrap();
    assert_eq!(payload.id(), batch.field("payload").unwrap().ty().id());
    assert_eq!(
        payload.id(),
        payload
            .field("children")
            .unwrap()
            .ty()
            .element()
            .unwrap()
            .id()
    );
}

#[test]
fn update_matches_published_presence() {
    use contract_fixture::Update;
    let graph = Update::schema();
    let root = graph.root();
    let [Representation::Json(fields)] = root.representations() else {
        panic!()
    };
    assert_eq!(
        root.field("name")
            .unwrap()
            .ty()
            .arguments()
            .next()
            .unwrap()
            .kind(),
        Kind::Text
    );
    assert!(fields[0].omit_none && !fields[0].required);
    assert!(fields[1].three_state && fields[1].omit_none);
    assert!(fields[2].omit_if_default && !fields[2].omit_none);
    assert!(fields[3].required && !fields[3].omit_none);
    assert!(fields[4].null_as_default);
    let value: Update = json::decode(br#"{"source":null,"name":null,"delay":null}"#).unwrap();
    assert_eq!(
        value,
        Update {
            name: None,
            actor: None,
            retries: Some(3),
            source: None,
            delay: 0
        }
    );
    assert_eq!(json::encode(&value).unwrap(), br#"{"source":null}"#);
    let bytes = br#"{"name":"","actor":null,"retries":null,"source":7,"delay":1}"#;
    let value: Update = json::decode(bytes).unwrap();
    assert_eq!(value.actor, Some(None));
    assert_eq!(value.retries, None);
    assert_eq!(json::encode(&value).unwrap(), bytes);
    assert!(json::decode::<Update>(br#"{"source":null,"delay":nulx}"#).is_err());
    assert!(json::decode::<Update>(b"{}").is_err());
}

#[test]
fn published_minimum_matches_constructor_and_wire() {
    use contract_fixture::{UserId, UserIdContract};
    let descriptor = UserIdContract::descriptor();
    assert_eq!(
        descriptor.graph.root().kind(),
        Kind::Newtype {
            bits: 64,
            minimum: Some(1)
        }
    );
    assert!(matches!(descriptor.covered, [Representation::JsonUnsigned]));
    let failure = UserId::try_from(0).unwrap_err();
    assert_eq!(
        failure,
        published::schema::BelowMinimum {
            value: 0,
            minimum: 1
        }
    );
    let err = json::decode::<UserId>(b" 0").unwrap_err();
    assert_eq!(err.offset, 1);
    assert_eq!(
        err.cause::<published::schema::BelowMinimum>(),
        Some(&failure)
    );
    for n in [1, 7, u64::MAX] {
        let id = UserId::try_from(n).unwrap();
        assert_eq!(u64::from(id), n);
        let bytes = n.to_string();
        assert_eq!(json::encode(&id).unwrap(), bytes.as_bytes());
        assert_eq!(json::decode::<UserId>(bytes.as_bytes()).unwrap(), id);
    }
}

#[test]
fn payload_uses_distinct_mappings_for_shared_storage() {
    use contract_fixture::Payload;
    use published::schema::JsonBinary;
    let input = br#"{"values":[222,173],"id":"DEadBEEF","mask":"AQI=","samples":[1,2,3]}"#;
    let value: Payload = json::decode(input).unwrap();
    assert_eq!(value.values, [222, 173]);
    assert_eq!(value.id, [222, 173, 190, 239]);
    assert_eq!(value.mask, [1, 2, 0, 0]);
    assert_eq!(value.samples, [1, 2, 3, 0]);
    for bad in [
        r#"{"values":[],"id":"ff","mask":"","samples":[]}"#,
        r#"{"values":[],"id":"deadbeef","mask":"AQIDBAU=","samples":[]}"#,
        r#"{"values":[],"id":"deadbeef","mask":"","samples":[1,2,3,4,5]}"#,
    ] {
        assert_eq!(
            json::decode::<Payload>(bad.as_bytes()).unwrap_err().kind,
            ErrorKind::ArrayLength(4)
        );
    }
    let output = json::encode(&value).unwrap();
    assert_eq!(
        output,
        br#"{"values":[222,173],"id":"deadbeef","mask":"AQIAAA==","samples":[1,2,3,0]}"#
    );
    assert_eq!(json::decode::<Payload>(&output).unwrap(), value);
    let graph = Payload::schema();
    let root = graph.root();
    let id = root.field("id").unwrap().ty();
    assert_eq!(id.kind(), Kind::Array(4));
    assert_eq!(id.element().unwrap().kind(), Kind::Unsigned(8));
    assert_eq!(id.id(), root.field("mask").unwrap().ty().id());
    let [Representation::Json(fields)] = root.representations() else {
        panic!()
    };
    assert_eq!(fields[0].binary, None);
    assert_eq!(fields[1].binary, Some(JsonBinary::Hex));
    assert_eq!(fields[2].binary, Some(JsonBinary::Base64));
    assert!(!fields[1].zero_pad && fields[2].zero_pad && fields[3].zero_pad);
}

#[test]
fn tagged_payloads_preserve_input_and_limits() {
    use contract_fixture::{Status, StatusContract};
    for (text, value) in [
        (r#"{"type":"Ready"}"#, Status::Ready),
        (r#"{"type":"Count","data":7}"#, Status::Count(7)),
        (
            r#"{"type":"Moved","data":{"x":3,"y":5}}"#,
            Status::Moved { x: 3, y: 5 },
        ),
    ] {
        assert_eq!(json::decode::<Status>(text.as_bytes()).unwrap(), value);
        assert_eq!(json::encode(&value).unwrap(), text.as_bytes());
    }
    let reordered = br#"{"data":7,"type":"Count"}"#;
    let limits = json::Limits {
        values: 3,
        ..Default::default()
    };
    assert_eq!(
        limits.decode::<Status>(reordered).unwrap(),
        Status::Count(7)
    );
    let unknown = br#"{"data":[1,2],"type":"Paused","extra":{"k":null}}"#;
    let value = json::decode::<Status>(unknown).unwrap();
    assert!(matches!(&value,Status::Unknown(raw) if raw.as_bytes()==unknown));
    assert_eq!(json::encode(&value).unwrap(), unknown);
    let bytes = br#" {"extra":null,"type":"Ready"} "#;
    let view = StatusContract::capture(bytes).unwrap();
    assert_eq!(*view, Status::Ready);
    assert_eq!(json::encode(&view).unwrap(), bytes);
    for invalid in [
        r#"{"type":"Count"}"#,
        r#"{"type":"Ready","data":1}"#,
        r#"{"type":"Paused","extra":{"a":1,"a":2}}"#,
        r#"{"data":0}"#,
    ] {
        assert!(StatusContract::capture(invalid.as_bytes()).is_err());
    }
    let mut message = bytes.to_vec();
    message.resize(96 * 1024, b' ');
    assert!(StatusContract::capture(&message).is_ok());
    message.push(b' ');
    assert!(StatusContract::capture(&message).is_err());
}

#[test]
fn scratch_borrows_and_escaped_input() {
    use contract_fixture::{LabelContract, Text};
    let input = br#"{"name":"A\u0026B","detail":"plain"}"#;
    let mut short = [0; 2];
    assert_eq!(
        json::decode_in::<Text>(input, &mut short).unwrap_err().kind,
        ErrorKind::ScratchTooSmall { needed_at_least: 3 }
    );
    let mut scratch = [0; 3];
    let view = LabelContract::capture(input, &mut scratch).unwrap();
    assert_eq!(view.name, "A&B");
    assert!(matches!(view.detail, std::borrow::Cow::Borrowed("plain")));
    assert_eq!(json::encode(&view).unwrap(), input);
    assert_eq!(&scratch, b"A&B");
    let text: Text = json::decode(br#"{"name":"abc","detail":"a\nb"}"#).unwrap();
    assert!(matches!(text.detail, std::borrow::Cow::Owned(_)));
}

#[test]
fn external_mapping_describes_input_and_output_separately() {
    let descriptor = TargetContract::descriptor();
    let [Representation::JsonExternal { tags, from_str }] = descriptor.covered else {
        panic!("expected external tags");
    };
    assert!(*from_str);
    assert_eq!(tags.len(), 2);
    assert_eq!((tags[0].field, tags[0].key), ("Static", "frequency"));
    assert_eq!(tags[1].key, "preset");
    let field = descriptor.graph.root().field(tags[0].field).unwrap();
    assert_eq!(field.id(), Some(3));
    assert_eq!(field.ty().kind(), Kind::Unsigned(32));
    let target = json::decode::<Target>(br#""7""#).unwrap();
    assert_eq!(target, Target::Static(7));
    assert_eq!(json::encode(&target).unwrap(), br#"{"frequency":7}"#);
    assert!(json::decode::<Target>(br#"{"frequency":7,"preset":null}"#).is_err());
}

/// Keep historical replay available when this release adds no cases.
#[published::contract(version = 2, closed, examples = self::EMPTY_CASES)]
#[wire::codec(json, external, from_str)]
#[derive(PartialEq)]
enum Count {
    /// Unsigned decimal input.
    #[variant(id = 1, tag = "count")]
    Value(u32),
}

const EMPTY_CASES: &[published::Example<Count>] = &[];

impl core::str::FromStr for Count {
    type Err = core::num::ParseIntError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        input.parse().map(Self::Value)
    }
}

#[test]
fn empty_slice_retains_the_typed_reader() {
    let suite = CountContract::descriptor().examples.unwrap();
    assert_eq!((suite.freeze)().unwrap(), Vec::new());
    assert_eq!(
        (suite.verify)(wire::Input::String("7"), Some(r#"{"count":7}"#)),
        Ok(())
    );
    assert_eq!((suite.verify)(wire::Input::String("bad"), None), Ok(()));
    assert_eq!(
        (suite.verify)(wire::Input::String("7"), None),
        Err("expected rejection")
    );
    assert!(
        contract_fixture::EventContract::descriptor()
            .examples
            .is_none()
    );
}

/// A deliberately non-identity conversion with an inverse writer.
#[published::contract(version = 1, examples = SHIFTED_CASES)]
#[wire::codec(via = u8)]
#[derive(Clone, Copy)]
struct Shifted(u8);

impl TryFrom<u8> for Shifted {
    type Error = core::num::TryFromIntError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        u8::try_from(u16::from(value) + 1).map(Self)
    }
}

impl From<Shifted> for u8 {
    fn from(value: Shifted) -> Self {
        value.0 - 1
    }
}

const SHIFTED_CASES: published::Examples<Shifted> = published::Examples::new()
    .accept_canonical("7", Shifted(8), "7")
    .reject("255");

#[test]
fn scalar_meaning_is_independent_of_reader_and_writer() {
    let suite = ShiftedContract::descriptor().examples.unwrap();
    assert_eq!(
        (suite.freeze)().unwrap(),
        [
            published::Case::Accept(wire::Input::Number("7"), "8".to_owned()),
            published::Case::Canonical(wire::Input::Number("7"), "7"),
            published::Case::Reject(wire::Input::Number("255")),
        ]
    );
    assert_eq!((suite.verify)(wire::Input::Number("7"), Some("8")), Ok(()));
    assert_eq!(
        (suite.verify)(wire::Input::Number("7"), Some("7")),
        Err("meaning changed")
    );
    assert_eq!((suite.canonical)(wire::Input::Number("7"), "7"), Ok(()));
    assert_eq!(
        (suite.canonical)(wire::Input::Number("7"), "8"),
        Err("canonical output bytes changed")
    );
    assert_eq!((suite.verify)(wire::Input::Number("255"), None), Ok(()));
    for invalid in ["255 1", "256", "-1", "null", r#""255""#] {
        assert_eq!(
            (suite.verify)(wire::Input::Number(invalid), None),
            Err("expected one unsigned JSON integer in range")
        );
    }
}

#[test]
fn wrong_input_kind_cannot_be_frozen_as_a_different_token() {
    use published::{Case, Cases, Input};

    #[published::contract(version = 1, cases = WRONG_ID)]
    #[wire::codec(via = u64)]
    #[derive(Clone, Copy, published::schema::TryFrom)]
    #[schema(min = 1)]
    struct Id(u64);

    impl From<Id> for u64 {
        fn from(id: Id) -> Self {
            id.0
        }
    }

    const WRONG_ID: Cases<Id> = Cases::new().reject(Input::String("7"));
    #[published::contract(version = 1, closed)]
    #[wire::codec(json, external, from_str, cases = WRONG_COUNT)]
    #[derive(PartialEq)]
    enum Counter {
        /// Decimal counter.
        #[variant(id = 1)]
        Count(u32),
    }

    impl core::str::FromStr for Counter {
        type Err = core::num::ParseIntError;

        fn from_str(input: &str) -> Result<Self, Self::Err> {
            input.parse().map(Self::Count)
        }
    }

    const WRONG_COUNT: &[Case<Counter>] = &[Case::Accept(Input::Number("7"), Counter::Count(7))];
    let scalar = IdContract::descriptor().examples.unwrap();
    assert_eq!(
        (scalar.freeze)(),
        Err("unsigned conversion cases require Input::Number")
    );

    let external = CounterContract::descriptor().examples.unwrap();
    assert_eq!(
        (external.freeze)(),
        Err("FromStr cases require Input::String")
    );
}
