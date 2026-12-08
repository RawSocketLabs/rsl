//! **`compress_message`** — encode a response two ways and compare. `to_compressed_bytes`
//! (RFC 1035 §4.1.4) points a repeated name back to its first occurrence, so the wire
//! form shrinks while decoding to the same message.
//!
//! Run with: `cargo run -p dns --example compress_message`

#![allow(clippy::print_stdout)]

use dns::{
    CompressionPointer, Header, Message, Name, NameSlot, QClass, QType, Question, RData, Record,
    State,
};
use std::net::Ipv4Addr;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A response where the question and answer share the name `www.example.com`.
    let name = "www.example.com";
    let question = Question::builder()
        .name_str(name)?
        .qtype(QType::A)
        .qclass(QClass::Internet)
        .build()?;
    let answer = Record::builder_for(name, RData::A(Ipv4Addr::new(1, 2, 3, 4)))
        .ttl(60)
        .build()?;
    let header = Header::builder()
        .id(0x1234)
        .state(State::builder().response(true).build()?)
        .build()?;
    let msg = Message::builder()
        .header(header)
        .questions(vec![question])
        .answers(vec![answer])
        .pointer_name(
            NameSlot::Answer(0),
            Name::builder().pointer(CompressionPointer::builder(12).build()?),
        )?
        .build()?;

    let plain = msg.to_bytes()?;
    let compressed = msg.to_compressed_bytes()?;

    println!("uncompressed: {} bytes", plain.len());
    println!("compressed:   {} bytes", compressed.len());
    println!("compressed:   {compressed:02x?}");

    // The answer's name is now the 2-byte pointer `c0 0c` (→ the question at offset 12)
    // instead of a repeated 17-byte `www.example.com`.
    let saved = plain.len() - compressed.len();
    println!("\nsaved {saved} bytes by pointing the answer name at the question");

    // Both forms decode to the same message — decode follows the pointer inline. (A
    // decoded message carries `Set` counts while `msg` built them `Auto`, so compare the
    // round-tripped bytes.)
    assert_eq!(Message::decode_exact(&compressed)?.to_bytes()?, plain);
    assert_eq!(Message::decode_exact(&plain)?.to_bytes()?, plain);
    println!("both forms round-trip to the same Message ✓");
    Ok(())
}
