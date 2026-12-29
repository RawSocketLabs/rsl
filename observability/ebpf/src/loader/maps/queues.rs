//! Maps without keys.

use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;

use super::{MapData, impl_map, mismatch, receive};
use crate::Plain;
use crate::maps::Mismatch;
use crate::sys;
use crate::uapi::MapType;

/// Remove the oldest value if there is no room (`BPF_EXIST`).
const REPLACE: u64 = 2;

/// Check a map without keys.
fn keyless<T: Plain>(map: &MapData, kinds: &[u32]) -> io::Result<()> {
    let layout = map.0.layout;
    if !kinds.contains(&layout.kind) {
        return Err(mismatch(Mismatch::Kind));
    }
    if layout.key_size != 0 {
        return Err(mismatch(Mismatch::KeySize));
    }
    if layout.value_size as usize != size_of::<T>() {
        return Err(mismatch(Mismatch::ValueSize));
    }
    Ok(())
}

/// The kernel says `ENOENT` for an empty queue.
fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// A queue, which gives back the oldest value first, or a stack, which gives
/// back the newest first.
#[derive(Debug)]
pub struct Queue<T>(MapData, PhantomData<fn() -> T>);

impl_map!(Queue<T>, 0);

impl<T: Plain> TryFrom<MapData> for Queue<T> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        keyless::<T>(&map, &[MapType::Queue.number(), MapType::Stack.number()])?;
        Ok(Self(map, PhantomData))
    }
}

impl<T: Plain> Queue<T> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<T2: Plain>(&self) -> io::Result<Queue<T2>> {
        self.0.clone().try_into()
    }

    /// Add a value.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, `E2BIG` if there is no room.
    pub fn push(&self, value: &T) -> io::Result<()> {
        // SAFETY: This map has no key and values of this width.
        unsafe { sys::update(self.0.as_fd(), &[], value.as_bytes(), 0) }
    }

    /// Add a value. If there is no room, the oldest one is lost.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn push_replacing(&self, value: &T) -> io::Result<()> {
        // SAFETY: As for `push`.
        unsafe { sys::update(self.0.as_fd(), &[], value.as_bytes(), REPLACE) }
    }

    /// Remove the next value. `None` if there is no value.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn pop(&self) -> io::Result<Option<T>> {
        // SAFETY: As for `push`, with room for one value.
        present(receive(|out| unsafe {
            sys::take(self.0.as_fd(), &[], out, 0)
        }))
    }

    /// Copy the next value and leave it. `None` if there is no value.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn peek(&self) -> io::Result<Option<T>> {
        // SAFETY: As for `pop`.
        present(receive(|out| unsafe {
            sys::lookup(self.0.as_fd(), &[], out, 0)
        }))
    }
}

/// A set that can say for certain only that a value is absent.
#[derive(Debug)]
pub struct BloomFilter<T>(MapData, PhantomData<fn() -> T>);

impl_map!(BloomFilter<T>, 0);

impl<T: Plain> TryFrom<MapData> for BloomFilter<T> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        keyless::<T>(&map, &[MapType::BloomFilter.number()])?;
        Ok(Self(map, PhantomData))
    }
}

impl<T: Plain> BloomFilter<T> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<T2: Plain>(&self) -> io::Result<BloomFilter<T2>> {
        self.0.clone().try_into()
    }

    /// Add a value to the set. Nothing can remove it.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn insert(&self, value: &T) -> io::Result<()> {
        // SAFETY: This map has no key and values of this width.
        unsafe { sys::update(self.0.as_fd(), &[], value.as_bytes(), 0) }
    }

    /// Was this value added? `false` is certain. `true` is wrong for a small
    /// share of the values that were not added.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn contains(&self, value: &T) -> io::Result<bool> {
        let mut bytes = value.as_bytes().to_vec();

        // SAFETY: As for `insert`. For this kind of map the kernel reads the
        // value.
        let found = unsafe { sys::lookup(self.0.as_fd(), &[], &mut bytes, 0) };
        Ok(present(found)?.is_some())
    }
}
