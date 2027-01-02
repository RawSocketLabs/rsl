use wire::codec;

#[codec(json, external)]
enum Duplicate {
    Value(u32),
    #[variant(tag = "Value")]
    Other(bool),
}

#[codec(json, external)]
enum NoPayload {
    Ready,
}

fn main() {}
