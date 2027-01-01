//! Compare compiled descriptors against actual reader and writer behavior.
use contract_fixture::{Event, catalog};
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
