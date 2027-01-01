use schema::Schema;

#[derive(Schema)]
struct Event {
    #[field(id = 1)]
    id: u64,

    #[field(id = 1)]
    retries: u32,
}

fn main() {}
