//! Resource records, registries, and record data.

pub mod rdata;
#[allow(clippy::module_inception)]
mod record;

pub use record::{RClass, RType, Record, RecordBuilder, RecordDataBuilder};
