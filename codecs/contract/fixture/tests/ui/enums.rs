use published::contract;
use wire::codec;

#[contract(version = 1)]
#[codec(json)]
enum Implicit {
    #[variant(id = 1)]
    Ready,
}

#[contract(version = 1, closed)]
#[codec(json)]
enum MissingId {
    Ready,
}

#[contract(version = 1, closed)]
#[codec(json)]
enum Duplicate {
    #[variant(id = 1)]
    Ready,
    #[variant(id = 1)]
    Waiting,
}

fn main() {}
