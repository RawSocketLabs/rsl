use bnb::bin;

#[bin(ctx(kind: u8))]
enum Message {
    #[bin(tag(kind = 1u8, r#kind = 2u8))]
    Value(u8),
}

fn main() {}
