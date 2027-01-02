use published::contract;
use wire::codec;

#[codec(json)]
#[contract(version = 1)]
struct WrongOrder {
    #[field(id = 1)]
    id: u32,
}

#[contract(version = 1)]
struct Unnumbered {
    id: u32,
}

#[codec(json)]
struct Collision {
    id: u32,
    #[json(name = "id")]
    other: u32,
}

#[codec(json)]
struct Ambiguous {
    #[json(required, default = 3)]
    count: u32,
}

#[codec(msgpack)]
struct Unsupported {
    id: u32,
}

fn main() {}
