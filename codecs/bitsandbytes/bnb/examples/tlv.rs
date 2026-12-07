//! **tlv** — a Type-Length-Value-style codec: a document is a `count`-driven sequence of
//! heterogeneous, self-describing records. A leading type byte (each variant's `magic`)
//! dispatches the record; its body — fixed, or length-prefixed for the variable ones — follows.
//! The "build your own extensible wire format" orchestration: enum `magic` dispatch +
//! `count_prefix` lengths (derived, never stored, checked at encode), composed into one message.
//!
//! Run with: `cargo run -p bitsandbytes --example tlv`

use bnb::bin;

/// One record. The leading byte (its `magic`) is the type tag; the body follows.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
enum Field {
    /// Format version carried as a 16-bit value.
    #[bin(magic = 0x01u8)]
    Version(u16),

    /// Length-prefixed name record.
    #[bin(magic = 0x02u8)]
    Name {
        /// Name bytes following the one-byte length.
        #[brw(count_prefix = u8)] // the length-prefixed value — works in a variant too
        #[try_str]
        text: Vec<u8>,
    },

    /// Time-to-live value carried in four bytes.
    #[bin(magic = 0x03u8)]
    Ttl(u32),

    /// Compression selector carried in one byte.
    #[bin(magic = 0x04u8)]
    Compression(u8),
}

/// A document: a record count, then that many self-describing records.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
struct Document {
    /// Records in wire order following the one-byte record count.
    #[brw(count_prefix = u8)]
    fields: Vec<Field>,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    let doc = Document {
        fields: vec![
            Field::Version(2),
            Field::Name {
                text: b"sensor-7".to_vec(),
            },
            Field::Ttl(3600),
            Field::Compression(1),
        ],
    };
    let bytes = doc.to_bytes().unwrap();
    println!("document: {} bytes  {bytes:02x?}", bytes.len());
    let back = Document::decode_exact(&bytes).unwrap();
    assert_eq!(back, doc);
    println!("{back:#?}");
    println!("all checks passed");
}
