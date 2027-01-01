use wire::codec;

#[codec(via = u32)]
struct Mismatch(u64);

#[derive(published::schema::TryFrom)]
#[schema(min = 256)]
struct Overflow(u8);

#[derive(published::schema::TryFrom)]
struct NoMinimum(u32);

#[derive(published::schema::Schema)]
struct Inner(#[schema(min = 1)] u64);

#[derive(published::schema::Schema)]
struct Numbered(#[field(id = 1)] u64);

#[derive(published::schema::Schema)]
struct Misplaced {
    #[schema(min = 1)]
    id: u64,
}

fn main() {}
