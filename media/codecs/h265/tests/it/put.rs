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

    /// Base layer only, with general limits and no extension.
    pub(crate) fn video(slots: u32, reorder: u32, latency: u32) -> Self {
        Self::default()
            .bits("0000 1 1 000000 000 1")
            .u(16, 0xffff)
            .profile()
            .bits("0")
            .ue(slots - 1)
            .ue(reorder)
            .ue(latency)
            .u(6, 0)
            .ue(0)
            .bits("0 0")
    }

    /// Base layer 4:2:0, 16×16 coding trees, four picture buffers, no optional tools.
    pub(crate) fn sequence(id: u32, width: u32, height: u32, depth: u32) -> Self {
        Self::before_pcm(id, width, height, depth)
            .bits("0")
            .ue(0)
            .bits("0 0 0 0 0")
    }

    /// Sequence up to, but excluding, `pcm_enabled_flag`.
    pub(crate) fn before_pcm(id: u32, width: u32, height: u32, depth: u32) -> Self {
        Self::before_pcm_with_poc(id, width, height, depth, 8)
    }

    /// As above, with a chosen picture order count width.
    pub(crate) fn before_pcm_with_poc(
        id: u32,
        width: u32,
        height: u32,
        depth: u32,
        poc_bits: u32,
    ) -> Self {
        Self::default()
            .bits("0000 000 1")
            .profile()
            .ue(id)
            .ue(1)
            .ue(width)
            .ue(height)
            .bits("0")
            .ue(depth - 8)
            .ue(depth - 8)
            .ue(poc_bits - 4)
            .bits("0")
            .ue(3)
            .ue(1)
            .ue(0)
            .ue(0)
            .ue(1)
            .ue(0)
            .ue(2)
            .ue(0)
            .ue(0)
            .bits("0 0 0")
    }

    /// One reference per list, default QP 26, no tiling or optional tools.
    pub(crate) fn picture(id: u32, sequence: u32) -> Self {
        Self::default()
            .ue(id)
            .ue(sequence)
            .bits("0 0 000 0 0")
            .ue(0)
            .ue(0)
            .se(0)
            .bits("0 0 0")
            .se(0)
            .se(0)
            .bits("0 0 0 0 0 0 0 0 0 0")
            .ue(0)
            .bits("0 0")
    }

    pub(crate) fn aligned(mut self) -> Self {
        self.0.push(1);
        self.0.resize(self.0.len().next_multiple_of(8), 0);
        self
    }

    pub(crate) fn data(mut self, bytes: &[u8]) -> Self {
        for &byte in bytes {
            self = self.u(8, u32::from(byte));
        }
        self
    }

    pub(crate) fn finish(self, number: u8) -> Vec<u8> {
        let aligned = self.aligned();
        let mut bytes = vec![number << 1, 1];
        for group in aligned.0.as_chunks::<8>().0 {
            let byte = group.iter().fold(0, |n, &b| n * 2 + b);
            if byte <= 3 && bytes.ends_with(&[0, 0]) {
                bytes.push(3);
            }
            bytes.push(byte);
        }
        bytes
    }
}
