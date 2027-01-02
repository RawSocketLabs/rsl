use published::contract;
use wire::codec;

#[contract(version = 1, examples = CASES)]
struct Record {}

#[contract(version = 1, closed, exclude(json), examples = CASES)]
enum Excluded {}

#[contract(version = 1, closed, examples = CASES, examples = CASES)]
enum Duplicate {}

#[contract(version = 1, closed, examples = CASES)]
#[codec(json, external)]
#[derive(PartialEq)]
enum ObjectOnly {
    #[variant(id = 1)]
    Value(u32),
}

const CASES: &[published::Example<ObjectOnly>] = &[];

fn main() {}
