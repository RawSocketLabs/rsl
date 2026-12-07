//! A stored `#[bw(calc = …)]` on an enum-variant field would be inert: a variant is encoded
//! as stored and an enum has no canonical form, so the expression would never even compile.
use bnb::bin;

/// Checks that stored variant fields cannot rely on canonical write calculations.
#[bin(big)]
enum Message {
    /// Tagged payload containing a stored calculation.
    #[bin(magic = 1u8)]
    Data {
        /// Stored length carrying the rejected write directive.
        #[bw(calc = this_is_never_compiled())]
        len: u8,

        /// Payload byte following the length.
        body: u8,
    },
}

fn main() {}
