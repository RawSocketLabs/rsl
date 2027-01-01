#![allow(overflowing_literals)]
use published::contract as publish;
use wire::codec;

#[codec(json)]
#[publish(version = 1)]
struct Reversed {
    #[field(id = 1)]
    id: u32,
}

type Count = u8;

#[publish(version = 1)]
#[codec(json)]
struct Overflow {
    #[field(id = 1)]
    #[json(default = 256)]
    count: Count,
}

fn main() {}
