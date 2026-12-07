use bnb::bin;

/// Branches on incomparable sets of named selectors.
#[bin(ctx(fid: u8, code: u8))]
enum CrossingConditions {
    /// Branch matching only the first selector.
    #[bin(tag(fid = 0x00))]
    First(u8),

    /// Branch matching only the second selector.
    #[bin(tag(code = 0x01))]
    Second(u8),
}

/// Repeats a selector name within one branch condition.
#[bin(ctx(fid: u8, code: u8))]
enum DuplicateCondition {
    /// Two conditions compete for the same selector.
    #[bin(tag(fid = 0x00, fid = 0x01))]
    First(u8),
}

/// Omits one selector from the catch-all representation.
#[bin(ctx(fid: u8, code: u8))]
enum MissingCapture {
    /// Branch matching the two zero selectors.
    #[bin(tag(fid = 0x00, code = 0x00))]
    First(u8),

    /// Fallback missing the first selector.
    #[catch_all]
    Unknown {
        /// Only captured selector in the fallback.
        code: u8,

        /// Payload byte following dispatch.
        raw: u8,
    },
}

/// Applies a wire directive to an off-wire captured selector.
#[bin(ctx(fid: u8, code: u8))]
enum CaptureWithCodec {
    /// Recognized selector combination.
    #[bin(tag(fid = 0x00, code = 0x00))]
    First(u8),

    /// Fallback capturing selectors supplied by context.
    #[catch_all]
    Unknown {
        /// Captured selector incorrectly marked temporary.
        #[br(temp)]
        fid: u8,

        /// Second captured selector.
        code: u8,

        /// Only payload byte read from the wire.
        raw: u8,
    },
}

/// Names a selector absent from the declared context.
#[bin(ctx(fid: u8, code: u8))]
enum UnknownParameter {
    /// Branch condition referring to an unknown parameter.
    #[bin(tag(other = 0x00, code = 0x00))]
    First(u8),
}

/// Combines single-selector dispatch with named conditions.
#[bin(ctx(fid: u8, code: u8), tag = code)]
enum MixedSyntax {
    /// Branch using named selectors under single-selector dispatch.
    #[bin(tag(fid = 0x00, code = 0x00))]
    First(u8),
}

fn main() {}

/// Checks that duplicate selectors in later variants are also diagnosed.
#[bin(ctx(fid: u8, code: u8))]
enum LaterDuplicate {
    /// Valid first selector combination.
    #[bin(tag(fid = 0x00, code = 0x00))]
    First(u8),

    /// Later branch repeating one selector.
    #[bin(tag(code = 0x01, code = 0x02))]
    Second(u8),
}

/// Checks that unknown selectors in later variants are also diagnosed.
#[bin(ctx(fid: u8, code: u8))]
enum LaterUnknownParameter {
    /// Valid first selector combination.
    #[bin(tag(fid = 0x00, code = 0x00))]
    First(u8),

    /// Later branch referring to an undeclared parameter.
    #[bin(tag(other = 0x01))]
    Second(u8),
}
