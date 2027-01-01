//! Puts down the numbers of a unit.

/// A unit in the making, as a string of bits.
#[derive(Clone)]
pub(crate) struct Put {
    first: u8,
    bits: String,
}

impl Put {
    /// `first` is its first byte: 32 times the importance, and the number of its kind.
    pub(crate) fn new(first: u8) -> Self {
        Self {
            first,
            bits: String::new(),
        }
    }

    /// Bits as they are. Spaces mean nothing.
    pub(crate) fn bits(mut self, bits: &str) -> Self {
        self.bits.extend(bits.chars().filter(|bit| *bit != ' '));
        self
    }

    /// `u(count)`
    pub(crate) fn u(self, count: usize, value: u32) -> Self {
        self.bits(&format!("{value:0count$b}"))
    }

    /// `ue(v)`, several times
    pub(crate) fn ue(mut self, values: impl IntoIterator<Item = u32>) -> Self {
        for value in values {
            let code = format!("{:b}", u64::from(value) + 1);
            self.bits.push_str(&"0".repeat(code.len() - 1));
            self.bits.push_str(&code);
        }
        self
    }

    /// `se(v)`, several times
    pub(crate) fn se(mut self, values: impl IntoIterator<Item = i32>) -> Self {
        for value in values {
            let size = value.unsigned_abs();
            self = self.ue([if value > 0 { 2 * size - 1 } else { 2 * size }]);
        }
        self
    }

    /// Zeros up to the next whole byte.
    pub(crate) fn align(mut self) -> Self {
        while !self.bits.len().is_multiple_of(8) {
            self.bits.push('0');
        }
        self
    }

    /// The bits of `more` after these.
    pub(crate) fn then(self, more: &Self) -> Self {
        self.bits(&more.bits)
    }

    /// The bits so far, for a message.
    pub(crate) fn shown(&self) -> &str {
        &self.bits
    }

    /// The bytes of the unit, with the bit that ends it and those that keep it from looking like a start code.
    pub(crate) fn unit(&self) -> Vec<u8> {
        let mut bits = format!("{}1", self.bits);
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let mut unit = vec![self.first];
        let mut zeros = 0;
        for at in (0..bits.len()).step_by(8) {
            let byte = u8::from_str_radix(&bits[at..at + 8], 2).unwrap();
            if zeros == 2 && byte <= 3 {
                unit.push(3);
                zeros = 0;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            unit.push(byte);
        }
        unit
    }
}
