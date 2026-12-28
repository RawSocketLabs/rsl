//! Byte-level contracts for the standalone reader.

mod declarations;
mod invalid;
mod layout;
mod properties;
mod shape;
mod typed;
mod types;

const NAMES: &[u8] = b"\0S\0f\0int\0E\0V\0g\0other\0";
const S: u32 = 1;
const F: u32 = 3;
const INT: u32 = 5;
const E: u32 = 9;
const V: u32 = 11;
const G: u32 = 13;
const FLAG: u32 = 1 << 31;
const INTEGER: [u32; 4] = [INT, 1 << 24, 4, 32];
const STRUCT: u32 = 4 << 24;
const UNION: u32 = 5 << 24;
const ENUM: u32 = 6 << 24;
const ENUM64: u32 = 19 << 24;

fn word(n: usize) -> u32 {
    n.try_into().unwrap()
}

fn section(records: &[u32]) -> Vec<u8> {
    encode(records, NAMES, false, false)
}

fn encode(records: &[u32], names: &[u8], big: bool, extended: bool) -> Vec<u8> {
    let bytes = |n: u32| {
        if big {
            n.to_be_bytes()
        } else {
            n.to_le_bytes()
        }
    };
    let mut out = if big {
        vec![0xeb, 0x9f, 1, 0]
    } else {
        vec![0x9f, 0xeb, 1, 0]
    };
    let size = word(records.len()) * 4;
    let (header, layout) = if extended { (32, 80) } else { (24, 0) };
    for n in [header, 0, size, size + layout, word(names.len())] {
        out.extend(bytes(n));
    }
    if extended {
        out.extend(bytes(size));
        out.extend(bytes(layout));
    }
    out.extend(records.iter().copied().flat_map(bytes));
    if extended {
        let mut table = [0; 80];
        for (index, length) in [
            (4, 4),
            (12, 12),
            (17, 12),
            (21, 12),
            (25, 8),
            (53, 8),
            (56, 4),
            (61, 12),
            (68, 4),
            (77, 12),
        ] {
            table[index] = length;
        }
        out.extend(table);
    }
    out.extend(names);
    out
}

fn simple(offset: u32) -> Vec<u8> {
    let mut records = vec![S, STRUCT | 1, 16, F, 2, offset];
    records.extend(INTEGER);
    section(&records)
}
