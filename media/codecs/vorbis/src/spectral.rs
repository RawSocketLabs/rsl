//! Vorbis I codebooks, floor 1, residue and mapping (§3, §7 and §8).

use crate::setup::{Bits, ilog};
use alloc::{vec, vec::Vec};

/// A binary Huffman node; negative links represent leaves.
#[derive(Default)]
struct Node([i32; 2]);

/// Packed vector lookup parameters.
pub(crate) struct Lookup {
    /// Offset of each component.
    pub(crate) minimum: f64,
    /// Scale of each encoded multiplicand.
    pub(crate) delta: f64,
    /// Add the preceding component within this vector.
    pub(crate) sequence: bool,
    /// Multiplicands in setup order.
    pub(crate) values: Vec<u16>,
    /// Whether each scalar entry encodes base-N indices.
    pub(crate) indexed: bool,
}

/// Scalar entropy tree and optional vector lookup.
pub(crate) struct Book {
    /// Internal nodes rooted at zero.
    tree: Vec<Node>,
    /// Number of components per vector.
    dimensions: usize,
    /// Mapping for vector books.
    lookup: Option<Lookup>,
}

impl Book {
    /// Whether this book can decode residue vectors.
    pub(crate) fn has_lookup(&self) -> bool {
        self.lookup.is_some()
    }

    pub(crate) fn new(lengths: &[u8], dimensions: usize, lookup: Option<Lookup>) -> Option<Self> {
        let mut tree = vec![Node::default()];
        // The available branches are the right siblings of previously assigned paths.
        let mut available = [None; 33];
        available[0] = Some(0_u64);
        for (entry, &length) in lengths.iter().enumerate() {
            let length = usize::from(length);
            if length == 0 {
                continue;
            }
            let (depth, word) = available[..=length]
                .iter()
                .enumerate()
                .filter_map(|(depth, &word)| Some((depth, word?)))
                .min_by_key(|&(_, word)| word)?;
            available[depth] = None;
            for (depth, branch) in available
                .iter_mut()
                .enumerate()
                .take(length + 1)
                .skip(depth + 1)
            {
                *branch = Some(word | (1 << (32 - depth)));
            }
            let mut node = 0;
            for depth in 1..=length {
                let side = ((word >> (32 - depth)) & 1) as usize;
                if depth == length {
                    tree[node].0[side] = !(i32::try_from(entry).ok()?);
                } else {
                    if tree[node].0[side] == 0 {
                        tree[node].0[side] = i32::try_from(tree.len()).ok()?;
                        tree.push(Node::default());
                    }
                    node = usize::try_from(tree[node].0[side]).ok()?;
                }
            }
        }
        // The §3.2.1 single-entry erratum accepts either bit for the sole leaf.
        if tree.len() == 1 && tree[0].0[1] == 0 {
            tree[0].0[1] = tree[0].0[0];
        }
        Some(Self {
            tree,
            dimensions,
            lookup,
        })
    }

    fn scalar(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let mut node = 0;
        loop {
            let link = self.tree[node].0[bits.read(1)?];
            if link < 0 {
                return usize::try_from(!link).ok();
            }
            if link == 0 {
                return None;
            }
            node = usize::try_from(link).ok()?;
        }
    }

    fn vector(&self, bits: &mut Bits<'_>, mut add: impl FnMut(usize, f64)) -> Option<()> {
        let mut entry = self.scalar(bits)?;
        let lookup = self.lookup.as_ref()?;
        let mut last = 0.0;
        for dimension in 0..self.dimensions {
            let index = if lookup.indexed {
                let index = entry % lookup.values.len();
                entry /= lookup.values.len();
                index
            } else {
                entry * self.dimensions + dimension
            };
            let value = f64::from(lookup.values[index]) * lookup.delta + lookup.minimum + last;
            add(dimension, value);
            if lookup.sequence {
                last = value;
            }
        }
        Some(())
    }
}

/// One floor 1 partition class.
#[derive(Clone, Copy, Default)]
pub(crate) struct Class {
    /// Number of control points in a partition.
    pub(crate) dimensions: usize,
    /// Bits of the subclass selector per point.
    pub(crate) subclasses: usize,
    /// Scalar book of packed subclass selectors.
    pub(crate) master: usize,
    /// Scalar book for each subclass, if coded.
    pub(crate) books: [Option<usize>; 8],
}

/// Floor 1 spectral envelope setup.
pub(crate) struct Floor {
    /// Gain table index scale.
    pub(crate) multiplier: usize,
    /// Control point abscissas in coding order.
    pub(crate) x: Vec<usize>,
    /// Class index per coded partition.
    pub(crate) partitions: Vec<usize>,
    /// Partition classes.
    pub(crate) classes: [Class; 16],
}

impl Floor {
    pub(crate) fn decode(
        &self,
        bits: &mut Bits<'_>,
        books: &[Book],
        coefficients: usize,
    ) -> Option<Vec<f64>> {
        if bits.read(1)? == 0 {
            return Some(Vec::new());
        }
        let range = [256_i32, 128, 86, 64][self.multiplier - 1];
        let width = ilog(usize::try_from(range - 1).ok()?);
        let mut y = vec![
            i32::try_from(bits.read(width)?).ok()?,
            i32::try_from(bits.read(width)?).ok()?,
        ];
        for &partition in &self.partitions {
            let class = &self.classes[partition];
            let mut selector = if class.subclasses == 0 {
                0
            } else {
                books[class.master].scalar(bits)?
            };
            let mask = (1 << class.subclasses) - 1;
            for _ in 0..class.dimensions {
                let value = match class.books[selector & mask] {
                    Some(book) => books[book].scalar(bits)?,
                    None => 0,
                };
                y.push(i32::try_from(value).ok()?);
                selector >>= class.subclasses;
            }
        }
        if y[..2].iter().any(|&y| y >= range) {
            return None;
        }
        let mut active = vec![false; y.len()];
        active[..2].fill(true);
        for i in 2..y.len() {
            let x = self.x[i];
            let low = (0..i)
                .filter(|&j| self.x[j] < x)
                .max_by_key(|&j| self.x[j])?;
            let high = (0..i)
                .filter(|&j| self.x[j] > x)
                .min_by_key(|&j| self.x[j])?;
            let offset = i32::try_from(x - self.x[low]).ok()?;
            let span = i32::try_from(self.x[high] - self.x[low]).ok()?;
            let predicted = y[low] + (y[high] - y[low]) * offset / span;
            let value = y[i];
            let upper = range - predicted;
            let room = 2 * upper.min(predicted);
            y[i] = if value == 0 {
                predicted
            } else {
                active[low] = true;
                active[high] = true;
                active[i] = true;
                if value >= room {
                    if upper > predicted {
                        value
                    } else {
                        predicted - value + upper - 1
                    }
                } else if value & 1 != 0 {
                    predicted - (value + 1) / 2
                } else {
                    predicted + value / 2
                }
            };
            if !(0..range).contains(&y[i]) {
                return None;
            }
        }
        let mut points: Vec<_> = (1..y.len()).filter(|&i| active[i]).collect();
        points.sort_unstable_by_key(|&i| self.x[i]);
        let mut curve = vec![0.0; coefficients];
        let multiplier = i32::try_from(self.multiplier).ok()?;
        let mut last = 0;
        for next in points {
            let start = self.x[last];
            let end = self.x[next];
            if start >= coefficients {
                break;
            }
            let from = y[last] * multiplier;
            let delta = y[next] * multiplier - from;
            let span = i32::try_from(end - start).ok()?;
            for (offset, gain) in curve[start..end.min(coefficients)].iter_mut().enumerate() {
                *gain = inverse_db(from + delta * i32::try_from(offset).ok()? / span);
            }
            last = next;
        }
        curve[self.x[last].min(coefficients)..].fill(inverse_db(y[last] * multiplier));
        Some(curve)
    }
}

fn inverse_db(index: i32) -> f64 {
    libm::pow(10.0, f64::from(index - 255) * (7.0 / 256.0))
}

/// Configuration of a residue submap.
pub(crate) struct Residue {
    /// Interleaving format, 0 through 2.
    pub(crate) kind: usize,
    /// First coded coefficient.
    pub(crate) begin: usize,
    /// Exclusive end of coded coefficients.
    pub(crate) end: usize,
    /// Coefficients per coded partition.
    pub(crate) partition: usize,
    /// Digit base for the classword.
    pub(crate) classifications: usize,
    /// Scalar codebook used in pass zero.
    pub(crate) classbook: usize,
    /// Vector book for each class and pass.
    pub(crate) stages: [[Option<usize>; 8]; 64],
}

impl Residue {
    pub(crate) fn decode(
        &self,
        bits: &mut Bits<'_>,
        books: &[Book],
        coefficients: usize,
        channels: &[usize],
        used: &[bool],
        spectrum: &mut [Vec<f64>],
    ) -> Option<()> {
        if !channels.iter().any(|&ch| used[ch]) {
            return Some(());
        }
        let interleaved = self.kind == 2;
        let actual = if interleaved {
            coefficients * channels.len()
        } else {
            coefficients
        };
        let begin = self.begin.min(actual);
        let partitions = (self.end.min(actual).saturating_sub(begin)) / self.partition;
        if partitions == 0 {
            return Some(());
        }
        let streams: Vec<_> = if interleaved {
            vec![0]
        } else {
            channels.iter().copied().filter(|&ch| used[ch]).collect()
        };
        let classbook = &books[self.classbook];
        let group = classbook.dimensions;
        let mut classes = vec![vec![0; partitions]; streams.len()];
        let mut digits = vec![0; group];
        for pass in 0..8 {
            for start in (0..partitions).step_by(group) {
                let end = (start + group).min(partitions);
                if pass == 0 {
                    for classes in &mut classes {
                        let mut word = classbook.scalar(bits)?;
                        for digit in digits.iter_mut().rev() {
                            *digit = word % self.classifications;
                            word /= self.classifications;
                        }
                        if word != 0 {
                            return None;
                        }
                        classes[start..end].copy_from_slice(&digits[..end - start]);
                    }
                }
                for partition in start..end {
                    let offset = begin + partition * self.partition;
                    for (stream, &channel) in streams.iter().enumerate() {
                        let Some(book) = self.stages[classes[stream][partition]][pass] else {
                            continue;
                        };
                        let book = &books[book];
                        let vectors = self.partition / book.dimensions;
                        if self.kind == 0 {
                            for column in 0..vectors {
                                book.vector(bits, |row, value| {
                                    spectrum[channel][offset + column + row * vectors] += value;
                                })?;
                            }
                        } else {
                            if !self.partition.is_multiple_of(book.dimensions) {
                                return None;
                            }
                            for start in (offset..offset + self.partition).step_by(book.dimensions)
                            {
                                book.vector(bits, |index, value| {
                                    let at = start + index;
                                    if interleaved {
                                        spectrum[channels[at % channels.len()]]
                                            [at / channels.len()] += value;
                                    } else {
                                        spectrum[channel][at] += value;
                                    }
                                })?;
                            }
                        }
                    }
                }
            }
        }
        Some(())
    }
}

/// Channel coupling and spectral configuration selection.
#[derive(Default)]
pub(crate) struct Mapping {
    /// Magnitude and angle channel pairs in forward order.
    pub(crate) coupling: Vec<(usize, usize)>,
    /// Submap index per channel.
    pub(crate) mux: Vec<usize>,
    /// Floor and residue indices per submap.
    pub(crate) submaps: Vec<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use super::{Bits, Book};

    #[test]
    fn unordered_codebook_follows_spec_assignment_order() {
        let book = Book::new(&[2, 4, 4, 4, 4, 2, 3, 3], 1, None).unwrap();
        // The §3.2.1 example codewords, packed in packet bit-read order.
        for (entry, byte) in [0b00, 0b0010, 0b1010, 0b0110, 0b1110, 0b01, 0b011, 0b111]
            .into_iter()
            .enumerate()
        {
            let bytes = [byte];
            let mut bits = Bits {
                bytes: &bytes,
                at: 0,
            };
            assert_eq!(book.scalar(&mut bits), Some(entry));
        }
    }

    #[test]
    fn sparse_single_leaf_consumes_either_bit() {
        let book = Book::new(&[0, 0, 1], 1, None).unwrap();
        let mut bits = Bits {
            bytes: &[0b10],
            at: 0,
        };
        assert_eq!(book.scalar(&mut bits), Some(2));
        assert_eq!(book.scalar(&mut bits), Some(2));
        assert_eq!(bits.at, 2);
    }
}
