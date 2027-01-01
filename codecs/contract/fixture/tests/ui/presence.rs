#![allow(overflowing_literals)]
use published::contract as publish;
use wire::codec;

type Maybe<T> = Option<T>;

#[codec(json)]
struct Ambiguous {
    actor: Maybe<Maybe<u32>>,
}

#[codec(json)]
struct Lost {
    #[json(default = 3, none = omit)]
    retries: Option<u32>,
}

#[codec(json)]
struct Required {
    #[json(three_state, required)]
    actor: Option<Option<u32>>,
}

#[codec(json)]
struct Overflow {
    #[json(default = 256)]
    retries: Option<u8>,
}

#[codec(json)]
struct LossyNull {
    #[json(default = 3, null_as_default)]
    retries: Option<u32>,
}

type Count = u8;

#[publish(version = 1)]
#[codec(json)]
struct ScalarOverflow {
    #[field(id = 1)]
    #[json(default = 256)]
    count: Count,
}

fn main() {}
