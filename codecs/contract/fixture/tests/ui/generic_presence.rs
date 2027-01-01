use published::schema::Schema;
use wire::codec;

#[codec(json)]
#[derive(Schema)]
struct Patch<T> {
    #[json(three_state)]
    actor: T,
}

#[codec(json)]
#[derive(Schema)]
struct Record<T> {
    value: T,
}

const _: &[published::schema::Representation] = Patch::<u32>::REPRESENTATIONS;
const _: &[published::schema::Representation] = Record::<Option<Option<u32>>>::REPRESENTATIONS;

fn main() {}
