use wire::codec;

#[codec(json)]
struct Ambiguous {
    #[codec(pad = 0)]
    data: [Option<u8>; 4],
}

#[codec(json)]
struct Wrong {
    #[json(base64)]
    data: Vec<u8>,
}

#[codec(json)]
struct Fill {
    #[codec(pad = 1)]
    data: [u8; 4],
}

fn main() {}
