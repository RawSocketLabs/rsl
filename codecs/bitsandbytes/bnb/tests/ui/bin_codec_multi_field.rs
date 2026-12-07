//! `codec` carries exactly one inner value — a multi-field tuple struct is rejected.
use bnb::bin;

/// Two independent words given a codec that requires a single-field newtype.
#[bin(codec = bnb::codecs::leb128)]
struct Pair(u64, u64);

fn main() {}
