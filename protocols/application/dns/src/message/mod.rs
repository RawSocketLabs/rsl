//! DNS messages, their sections, and wire encoding.

pub mod header;
mod message;
pub mod question;
mod wire;

pub use message::Message;
pub use message::builder::{MessageBuilder, NameSlot, RecordSection};
