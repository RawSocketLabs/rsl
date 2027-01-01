//! Independent schema consumer with a renamed runtime dependency.
#![no_std]
#![forbid(unsafe_code)]

use logical_schema::Schema;

/// A logical event without wire mappings.
#[derive(Schema)]
pub struct Event {
    /// Event identifier.
    #[field(id = 1)]
    pub id: u64,

    /// Retry count.
    #[field(id = 2)]
    pub retries: u32,
}

/// Repeated event types and two different uses of a count.
#[derive(Schema)]
pub struct r#Pair {
    /// First event.
    #[field(id = 1)]
    pub first: Event,

    /// Second event, without a declared ID.
    pub second: Event,

    /// Interval between events.
    #[field(unit = "ms")]
    pub delay: u32,

    /// Rate with a raw Rust identifier.
    #[field(unit = "Hz")]
    pub r#type: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use logical_schema::Kind;

    #[test]
    fn inspect_event() {
        let graph = Event::schema();
        let root = graph.root();
        assert_eq!(root.name(), "Event");
        assert_eq!(root.kind(), Kind::Struct);
        assert!(root.representations().is_empty());
        assert!(
            root.fields()
                .map(logical_schema::Field::name)
                .eq(["id", "retries"])
        );
        let id = root.field("id").unwrap();
        assert_eq!(id.id(), Some(1));
        assert_eq!(id.unit(), None);
        assert_eq!(id.ty().kind(), Kind::Unsigned(64));
        let retries = root.field("retries").unwrap();
        assert_eq!(retries.id(), Some(2));
        assert_eq!(retries.ty().kind(), Kind::Unsigned(32));
        assert_ne!(id.ty().id(), retries.ty().id());
        assert!(root.field("missing").is_none());
    }

    #[test]
    fn repeated_types_share_nodes_but_keep_field_metadata() {
        let graph = Pair::schema();
        assert_eq!(graph.root().name(), "Pair");
        let root = graph.root();
        let first = root.field("first").unwrap().ty();
        let second = root.field("second").unwrap();
        assert_eq!(second.id(), None);
        assert_eq!(first.id(), second.ty().id());
        let delay = root.field("delay").unwrap();
        let rate = root.field("type").unwrap();
        assert_eq!(delay.ty().id(), rate.ty().id());
        assert_eq!(delay.ty().id(), first.field("retries").unwrap().ty().id());
        assert_eq!(delay.unit(), Some("ms"));
        assert_eq!(rate.unit(), Some("Hz"));
    }
}
