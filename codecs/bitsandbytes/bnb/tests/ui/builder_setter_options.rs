//! Setter options must be consistent across attributes and independent of field defaults.
/// A skipped method cannot be renamed on a later attribute.
#[derive(bnb::Builder)]
struct SkipThenRename {
    /// Field carrying the conflicting options.
    #[builder(skip_setter)]
    #[builder(setter = "value")]
    byte: u8,
}

/// The same options conflict in reverse order.
#[bnb::bin(big)]
struct RenameThenSkip {
    /// Field carrying the conflicting options.
    #[builder(setter = "value", skip_setter)]
    byte: u8,
}

/// A missing setter has no visibility.
#[derive(bnb::Builder)]
struct PrivateSkip {
    /// Field carrying the conflicting options.
    #[builder(private, skip_setter)]
    byte: u8,
}

/// The setter accepts only one method name.
#[derive(bnb::Builder)]
struct DuplicateName {
    /// Field carrying the conflicting options.
    #[builder(setter = "first", setter = "second")]
    byte: u8,
}

/// Omission cannot be specified twice.
#[derive(bnb::Builder)]
struct DuplicateSkip {
    /// Field carrying the conflicting options.
    #[builder(skip_setter, skip_setter)]
    byte: u8,
}

/// A path cannot name a method.
#[derive(bnb::Builder)]
struct InvalidName {
    /// Field carrying the conflicting options.
    #[builder(setter = "not::a_method")]
    byte: u8,
}

fn main() {}
