//! **archive** — random-access reading with `SeekReader`: a container whose header is an index
//! of `(offset, length)` records that we seek to and read **out of order**. The large-file /
//! container case — you jump around a `Read + Seek` source instead of streaming it front to
//! back. (`SeekReader::new(File)` works identically; a `Cursor` keeps the example self-contained.)
//!
//! Run with: `cargo run -p bitsandbytes --example archive`

use bnb::{SeekReader, Source, bin};
use std::io::Cursor;

/// One index entry: where a blob lives in the file (byte offset from the start) and its length.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
struct Entry {
    /// Blob start in bytes from the beginning of the archive.
    offset: u32,

    /// Blob size in bytes.
    len: u16,
}

/// The archive header: a count-driven index. Blobs live at the offsets the entries point at —
/// not necessarily in order.
#[bin(big)]
#[derive(Debug, PartialEq, Eq, Clone)]
struct Index {
    /// Blob locations in index order, preceded by a one-byte count.
    #[brw(count_prefix = u8)] // the entry count — derived, never stored, checked at encode
    entries: Vec<Entry>,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() -> Result<(), bnb::BitError> {
    let blob_a = b"hello".as_slice();
    let blob_b = b"world!!".as_slice();

    // header = count-prefix byte + 2 entries — the entry size is DERIVED from the type
    // (`Entry` is a fixed `#[bin]` message), so adding a field can't silently skew offsets.
    let header_len = 1 + 2 * (<Entry as bnb::FixedBitLen>::BIT_LEN / 8) as usize;
    let off_a = u32::try_from(header_len).expect("two-entry example index fits u32");
    let off_b = off_a + u32::try_from(blob_a.len()).expect("example blob fits u32");
    let index = Index {
        entries: vec![
            Entry {
                offset: off_a,
                len: u16::try_from(blob_a.len()).expect("example blob fits u16"),
            },
            Entry {
                offset: off_b,
                len: u16::try_from(blob_b.len()).expect("example blob fits u16"),
            },
        ],
    };

    let mut file = index.to_bytes()?;
    file.extend_from_slice(blob_a);
    file.extend_from_slice(blob_b);
    println!("archive: {} bytes  {file:02x?}", file.len());

    // Read it back over a seekable source (a Cursor here; a std::fs::File is the same).
    let mut src = SeekReader::new(Cursor::new(file));
    let index = Index::decode(&mut src)?;
    println!("{index:#?}");

    // Random access: seek to each entry's offset and read its blob — reversed, to prove it.
    let mut blobs = Vec::new();
    for entry in index.entries.iter().rev() {
        src.seek_to_bit(entry.offset as usize * 8)?;
        let blob = src.read_bytes(entry.len as usize)?; // bulk read at the seeked offset
        println!(
            "  @{:>2} ({} bytes): {:?}",
            entry.offset,
            entry.len,
            String::from_utf8_lossy(&blob)
        );
        blobs.push(blob);
    }
    assert_eq!(blobs, [blob_b, blob_a]);

    println!("all checks passed");
    Ok(())
}
