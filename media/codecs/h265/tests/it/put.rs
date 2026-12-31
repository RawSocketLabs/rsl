//! Emit fields in specification order, with explicit widths and no reader code.

/// Each element is one bit in the unescaped payload.
#[derive(Clone, Default)]
pub(crate) struct Put(Vec<u8>);

impl Put {
    pub(crate) fn bits(mut self, value: &str) -> Self {
        for ch in value.bytes().filter(|&ch| ch != b' ') {
            assert!(matches!(ch, b'0' | b'1'));
            self.0.push(ch - b'0');
        }
        self
    }

    pub(crate) fn u(mut self, width: u32, value: u32) -> Self {
        assert!(width <= 32 && (width == 32 || value < 1 << width));
        for bit in (0..width).rev() {
            self.0.push(u8::from(value & (1 << bit) != 0));
        }
        self
    }

    pub(crate) fn ue(self, value: u32) -> Self {
        let width = (value + 1).ilog2();
        self.u(width, 0).u(width + 1, value + 1)
    }

    pub(crate) fn se(self, value: i32) -> Self {
        let code = value.unsigned_abs() * 2 - u32::from(value > 0);
        self.ue(code)
    }

    /// The general profile, including all six constraint bytes.
    pub(crate) fn profile(self) -> Self {
        self.profile_with_sources(0xb0)
    }

    pub(crate) fn profile_with_sources(self, flags: u8) -> Self {
        self.u(8, 1)
            .u(32, 0x6000_0000)
            .u(32, u32::from(flags) << 24)
            .u(16, 0)
            .u(8, 93)
    }

    pub(crate) fn finish(mut self, number: u8) -> Vec<u8> {
        self.0.push(1);
        self.0.resize(self.0.len().next_multiple_of(8), 0);
        let mut bytes = vec![number << 1, 1];
        for group in self.0.as_chunks::<8>().0 {
            let byte = group.iter().fold(0, |n, &b| n * 2 + b);
            if byte <= 3 && bytes.ends_with(&[0, 0]) {
                bytes.push(3);
            }
            bytes.push(byte);
        }
        bytes
    }
}
