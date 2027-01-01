//! Construct an uncompressed header in the order of sections 6.1 and 6.2.

/// A short bit string for one test frame.
#[derive(Clone, Default)]
pub(crate) struct Put(String);

impl Put {
    pub(crate) fn bits(mut self, value: &str) -> Self {
        self.0.extend(value.chars().filter(|&c| c != ' '));
        self
    }

    pub(crate) fn u(self, count: usize, number: u32) -> Self {
        assert!(number < 1 << count);
        self.bits(&format!("{number:0count$b}"))
    }

    pub(crate) fn profile(number: u32) -> Self {
        let value = Self::default()
            .bits("10")
            .u(1, number & 1)
            .u(1, number >> 1);
        if number == 3 { value.bits("0") } else { value }
    }

    pub(crate) fn key(profile: u32, colors: &str) -> Self {
        Self::profile(profile)
            .bits("0 0 1 0")
            .u(24, 0x0049_8342)
            .bits(colors)
    }

    pub(crate) fn size(self, w: u32, h: u32) -> Self {
        self.u(16, w - 1).u(16, h - 1)
    }

    pub(crate) fn bytes(self, rest: &[u8]) -> Vec<u8> {
        let mut bits = self.0;
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let mut data: Vec<_> = (0..bits.len())
            .step_by(8)
            .map(|at| u8::from_str_radix(&bits[at..at + 8], 2).unwrap())
            .collect();
        data.extend_from_slice(rest);
        data
    }

    /// No context save, parallel, context 0. No filter, lossless, no segments.
    pub(crate) fn finish(self, grid: &str) -> Vec<u8> {
        self.bits("0 1 00  000000 000 0  00000000 000  0")
            .bits(grid)
            .u(16, 1)
            .bytes(&[0, 0])
    }
}
