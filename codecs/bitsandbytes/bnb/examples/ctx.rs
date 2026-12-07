//! **ctx** — context-driven parsing: a tagged-union `Body` whose variant is chosen by an
//! **off-wire** selector (`tag`, threaded down via `ctx`), and a parent that recomputes that
//! selector from the chosen variant so the two never drift. The "a header field decides how the
//! body parses" orchestration — where the discriminant lives apart from the payload.
//!
//! Run with: `cargo run -p bitsandbytes --example ctx`

use bnb::bin;

/// The payload. Its discriminant (`kind`) is **not** part of this type's bytes — the parent
/// carries it and passes it down as context; each variant declares which `kind` selects it.
#[bin(big, ctx(kind: u8), tag = kind)]
#[derive(Debug, PartialEq, Clone)]
enum Body {
    /// Login body selected by tag 1.
    #[bin(tag = 1)]
    Login {
        /// Identifier of the user logging in.
        user_id: u32,
    },

    /// Chat body selected by tag 2.
    #[bin(tag = 2)]
    Chat {
        /// Message bytes with a one-byte length.
        #[brw(count_prefix = u8)] // derived, never stored, checked at encode
        #[try_str]
        text: Vec<u8>,
    },

    /// Empty body selected by tag 3.
    #[bin(tag = 3)]
    Ping,
}

/// Envelope passing its discriminant to the nested body decoder.
#[bin(big)]
#[derive(Debug, PartialEq, Clone)]
struct Packet {
    // `kind` is written from the body (so it can't drift) and read as a throwaway local that
    // selects the variant — it's on the wire once, but isn't a stored field.
    /// Wire tag selecting the body variant.
    #[br(temp)]
    #[bw(calc = self.body.tag())]
    kind: u8,

    /// Sequence number between the tag and the body.
    seq: u16,

    /// Payload interpreted using the envelope’s tag.
    #[br(ctx { kind })]
    body: Body,
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    for body in [
        Body::Login { user_id: 0xCAFE },
        Body::Chat {
            text: b"hi there".to_vec(),
        },
        Body::Ping,
    ] {
        let pkt = Packet {
            seq: 1,
            body: body.clone(),
        };
        let bytes = pkt.to_bytes().unwrap();
        println!("kind {} -> {} bytes  {bytes:02x?}", body.tag(), bytes.len());
        assert_eq!(Packet::decode_exact(&bytes).unwrap(), pkt);
    }

    // Show one fully decoded.
    let pkt = Packet::decode_exact(
        &Packet {
            seq: 9,
            body: Body::Login { user_id: 0xCAFE },
        }
        .to_bytes()
        .unwrap(),
    )
    .unwrap();
    println!("{pkt:#?}");
    println!("all checks passed");
}
