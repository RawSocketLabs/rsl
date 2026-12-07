/// Decoded packet with an owned copy of its body.
#[derive(Debug, PartialEq)]
pub struct Packet {
    /// Discriminator from the first input byte.
    pub kind: u8,

    /// Body bytes following the two-byte big-endian length.
    pub payload: Vec<u8>,
}

pub fn decode(input: &[u8]) -> Packet {
    let kind = input[0];
    let payload_len = usize::from(u16::from_be_bytes([input[1], input[2]]));
    let mut payload = Vec::with_capacity(payload_len);
    payload.extend_from_slice(&input[3..3 + payload_len]);
    Packet { kind, payload }
}
