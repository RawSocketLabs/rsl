//! Putting atoms together.

use alloc::vec::Vec;

use crate::Code;

/// Atoms being written, one after or inside another.
#[derive(Debug, Default)]
pub(crate) struct Atoms(Vec<u8>);

/// An atom that is not finished yet.
#[must_use = "its size is wrong until it is closed"]
pub(crate) struct Open(usize);

impl Atoms {
    pub(crate) const fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Starts an atom. What is written until it is [closed](Self::close) goes inside.
    pub(crate) fn open(&mut self, code: Code) -> Open {
        let at = self.len();
        self.word(0);
        self.raw(&code.0);
        Open(at)
    }

    /// Ends an atom. Whoever builds one has to see to it that it is under 4 GiB.
    pub(crate) fn close(&mut self, Open(at): Open) {
        let size = u32::try_from(self.len() - at).expect("its size was limited beforehand");
        self.0[at..at + 4].copy_from_slice(&size.to_be_bytes());
    }

    /// Writes a whole atom.
    pub(crate) fn atom(&mut self, code: Code, body: &[u8]) {
        let open = self.open(code);
        self.raw(body);
        self.close(open);
    }

    /// Writes an atom that holds a version, flags of zero, and rows of numbers after their count.
    pub(crate) fn table<const N: usize>(
        &mut self,
        code: Code,
        version: u8,
        rows: impl ExactSizeIterator<Item = [u32; N]>,
    ) {
        let open = self.open(code);
        self.raw(&[version, 0, 0, 0]);
        self.count(rows.len());
        rows.flatten().for_each(|word| self.word(word));
        self.close(open);
    }

    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    pub(crate) fn word(&mut self, word: u32) {
        self.raw(&word.to_be_bytes());
    }

    pub(crate) fn words(&mut self, words: &[u32]) {
        for &word in words {
            self.word(word);
        }
    }

    /// Writes how many of something follow.
    pub(crate) fn count(&mut self, count: usize) {
        self.word(u32::try_from(count).expect("no more than there are samples"));
    }

    /// Writes a time in 64 bits if `wide`, or else in 32, which it then has to fit.
    pub(crate) fn time(&mut self, ticks: u64, wide: bool) {
        if wide {
            self.raw(&ticks.to_be_bytes());
        } else {
            self.word(u32::try_from(ticks).expect("it was found to fit"));
        }
    }

    /// Writes the head of an `mdat` that is to hold `size` bytes.
    pub(crate) fn start_data(&mut self, size: u64, wide: bool) {
        if wide {
            self.word(1);
            self.raw(&Code::MDAT.0);
            self.raw(&(size + 16).to_be_bytes());
        } else {
            self.time(size + 8, false);
            self.raw(&Code::MDAT.0);
        }
    }
}

/// Values of samples in order, where many in a row are often the same.
#[derive(Clone, Debug)]
pub(crate) struct Runs<T>(Vec<(u32, T)>);

impl<T: Copy + PartialEq> Runs<T> {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    /// Adds `count` samples, of which there must be one at least.
    pub(crate) fn push(&mut self, count: u32, value: T) {
        match self.0.last_mut() {
            Some((alike, last)) if *last == value => *alike += count,
            _ => self.0.push((count, value)),
        }
    }

    /// The value of the last sample.
    pub(crate) fn last(&self) -> Option<T> {
        self.0.last().map(|&(_, value)| value)
    }

    /// Changes the value of the last sample alone.
    pub(crate) fn set_last(&mut self, value: T) {
        if let Some((alike, _)) = self.0.last_mut() {
            *alike -= 1;
            if *alike == 0 {
                self.0.pop();
            }
            self.push(1, value);
        }
    }

    pub(crate) fn rows(&self) -> &[(u32, T)] {
        &self.0
    }

    /// The value of all of them, if they have the same.
    pub(crate) fn single(&self) -> Option<T> {
        match self.0[..] {
            [(_, value)] => Some(value),
            _ => None,
        }
    }

    /// The value of each.
    pub(crate) fn each(&self) -> impl Iterator<Item = T> {
        let runs = self.0.iter();
        runs.flat_map(|&(alike, value)| (0..alike).map(move |_| value))
    }
}
