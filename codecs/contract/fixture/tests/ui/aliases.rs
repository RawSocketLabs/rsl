#![allow(overflowing_literals)]
use published::contract as publish;
use wire::codec;

#[codec(json)]
#[publish(version = 1)]
struct Reversed {
    #[field(id = 1)]
    id: u32,
}

fn main() {}
