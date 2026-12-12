//! Domain names, labels, and compression policies.

pub mod compression;
pub mod label;
#[allow(clippy::module_inception)]
mod name;

pub use name::{
    CompressionDict, EncodedName, Name, NameBuilder, error_tag, write_name_uncompressed,
};
