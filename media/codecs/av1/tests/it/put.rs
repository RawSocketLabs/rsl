//! Puts down the numbers of a unit.

/// The numbers of the kinds of units.
pub(crate) const SEQUENCE: u8 = 1;
pub(crate) const DELIMITER: u8 = 2;
pub(crate) const FRAME_HEADER: u8 = 3;
pub(crate) const TILES: u8 = 4;
pub(crate) const FRAME: u8 = 6;
pub(crate) const REPEATED_HEADER: u8 = 7;
pub(crate) const TILE_LIST: u8 = 8;

/// A unit in the making, as a string of bits.
#[derive(Clone, Default)]
pub(crate) struct Put {
    bits: String,
    layer: Option<(u8, u8)>,
}

impl Put {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Bits as they are. Spaces mean nothing.
    pub(crate) fn bits(mut self, bits: &str) -> Self {
        self.bits.extend(bits.chars().filter(|bit| *bit != ' '));
        self
    }

    /// `f(count)`
    pub(crate) fn u(self, count: usize, value: u32) -> Self {
        self.bits(&format!("{value:0count$b}"))
    }

    /// Puts the unit into a layer: the temporal and the spatial one.
    pub(crate) fn layer(mut self, temporal: u8, spatial: u8) -> Self {
        self.layer = Some((temporal, spatial));
        self
    }

    /// The first `count` bits.
    pub(crate) fn cut(mut self, count: usize) -> Self {
        self.bits.truncate(count);
        self
    }

    /// Whether they end with a whole byte.
    pub(crate) fn is_aligned(&self) -> bool {
        self.bits.len().is_multiple_of(8)
    }

    /// The bits of `more` after these.
    pub(crate) fn then(self, more: &Self) -> Self {
        self.bits(&more.bits)
    }

    /// The whole unit, with the bit that ends it.
    pub(crate) fn unit(&self, kind: u8) -> Vec<u8> {
        self.clone().bits("1").unit_with(kind, &[])
    }

    /// The whole unit, with zeros up to the next whole byte and then these bytes.
    pub(crate) fn unit_with(&self, kind: u8, rest: &[u8]) -> Vec<u8> {
        let mut bits = self.bits.clone();
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let bytes = (0..bits.len()).step_by(8);
        let mut body: Vec<u8> = bytes
            .map(|at| u8::from_str_radix(&bits[at..at + 8], 2).unwrap())
            .collect();
        body.extend(rest);

        // The size has one byte, so nothing here is longer than that.
        let size = u8::try_from(body.len()).unwrap();
        assert!(size < 0x80);
        let mut unit = vec![kind * 8 + 2];
        if let Some((temporal, spatial)) = self.layer {
            unit[0] += 4;
            unit.push(temporal * 32 + spatial * 8);
        }
        unit.push(size);
        unit.extend(body);
        unit
    }
}
