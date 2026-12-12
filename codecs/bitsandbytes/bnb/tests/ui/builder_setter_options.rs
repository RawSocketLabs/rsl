//! Setter options must be consistent across attributes and independent of field defaults.
#[derive(bnb::Builder)]
struct SkipThenRename {
    #[builder(skip_setter)]
    #[builder(setter = "value")]
    byte: u8,
}

#[bnb::bin(big)]
struct RenameThenSkip {
    #[builder(setter = "value", skip_setter)]
    byte: u8,
}

#[derive(bnb::Builder)]
struct PrivateSkip {
    #[builder(private, skip_setter)]
    byte: u8,
}

#[derive(bnb::Builder)]
struct DuplicateName {
    #[builder(setter = "first", setter = "second")]
    byte: u8,
}

#[derive(bnb::Builder)]
struct DuplicateSkip {
    #[builder(skip_setter, skip_setter)]
    byte: u8,
}

#[derive(bnb::Builder)]
struct InvalidName {
    #[builder(setter = "not::a_method")]
    byte: u8,
}

fn main() {}
