use bnb::bitfield;

/// Assigns a nine-bit range inside an eight-bit backing word.
#[bitfield(u8)]
struct OutOfBacking {
    /// Field whose upper range endpoint exceeds the backing width.
    #[bits(0..=8)]
    value: u16,
}

fn main() {}
