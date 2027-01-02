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

#[codec(json, external)]
#[derive(published::schema::Schema)]
enum UnsupportedSchema {
    Value(u32),
}

fn main() {}
