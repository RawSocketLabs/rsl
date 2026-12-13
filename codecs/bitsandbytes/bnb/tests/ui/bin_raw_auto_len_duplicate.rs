use bnb::{WireLen, bin};

#[bin(big)]
#[derive(Clone)]
struct Header {
    len: WireLen<u8>,
}

#[bin(big, auto_len(header.len = bytes(body), r#header.r#len = bytes(body)))]
struct Message {
    header: Header,
    #[br(count = 1)]
    body: Vec<u8>,
}

fn main() {}
