//! Typed relocations composed from independent sets of kernel features.

use alloc::collections::BTreeMap;
use core::fmt;

/// A scalar in the object's native byte order. Width is part of its identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    /// Four-byte word.
    U32(u32),

    /// Eight-byte word.
    U64(u64),
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Self::U32(value)
    }
}

impl From<u64> for Value {
    fn from(value: u64) -> Self {
        Self::U64(value)
    }
}

/// Two features require different values or widths for one global.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Conflict<'a> {
    /// The conflicting symbol. Values may contain kernel addresses and
    /// are deliberately excluded from diagnostics.
    pub name: &'a str,
}

impl fmt::Display for Conflict<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "conflicting bindings for eBPF global {}", self.name)
    }
}

impl core::error::Error for Conflict<'_> {}

/// Required overrides, kept alive until relocation is complete.
///
/// ```
/// use rsl_ebpf::globals::Globals;
/// let mut globals = Globals::default();
/// globals.set("PAGE_SIZE", 4096u64)?;
/// globals.extend([("OFF_PID", 16u32), ("OFF_COMM", 24u32)])?;
/// assert!(globals.set("PAGE_SIZE", 4096u32).is_err());
/// # Ok::<(), rsl_ebpf::globals::Conflict<'static>>(())
/// ```
#[derive(Default)]
pub struct Globals<'a>(BTreeMap<&'a str, Value>);

impl<'a> Globals<'a> {
    /// Bind a required symbol, coalescing identical declarations.
    ///
    /// # Errors
    ///
    /// Returns [`Conflict`] if the symbol already has a different value or width.
    pub fn set(&mut self, name: &'a str, value: impl Into<Value>) -> Result<(), Conflict<'a>> {
        let value = value.into();
        if *self.0.entry(name).or_insert(value) != value {
            return Err(Conflict { name });
        }
        Ok(())
    }

    /// Bind a group atomically, including checks for conflicts within the group.
    ///
    /// # Errors
    ///
    /// Returns [`Conflict`] on the first inconsistent binding, leaving the existing plan
    /// unchanged.
    pub fn extend<V: Into<Value>>(
        &mut self,
        bindings: impl IntoIterator<Item = (&'a str, V)>,
    ) -> Result<(), Conflict<'a>> {
        let mut pending = Self::default();
        for (name, value) in bindings {
            let value = value.into();
            if self.0.get(name).is_some_and(|&existing| existing != value) {
                return Err(Conflict { name });
            }
            pending.set(name, value)?;
        }
        self.0.append(&mut pending.0);
        Ok(())
    }

    /// Iterate in symbol order, once per symbol.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&'a str, Value)> + '_ {
        self.0.iter().map(|(&name, &value)| (name, value))
    }

    /// Create a loader with all bindings required. Aya checks the object's
    /// symbols and sizes when loading. No pointers outlive this plan.
    #[cfg(feature = "aya")]
    pub(crate) fn loader(&self) -> aya::EbpfLoader<'_> {
        let mut loader = aya::EbpfLoader::new();
        for (&name, value) in &self.0 {
            match value {
                Value::U32(v) => loader.override_global(name, v, true),
                Value::U64(v) => loader.override_global(name, v, true),
            };
        }
        loader
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_overrides_must_agree_on_width_and_value() {
        let mut plan = Globals::default();
        plan.set("v", u64::MAX).unwrap();
        plan.set("v", u64::MAX).unwrap();
        assert_eq!(plan.set("v", 0u64), Err(Conflict { name: "v" }));
        plan.set("a", 0u32).unwrap();
        assert!(plan.set("a", 0u64).is_err());
        assert_eq!(
            plan.iter().collect::<alloc::vec::Vec<_>>(),
            [("a", Value::U32(0)), ("v", Value::U64(u64::MAX))]
        );
    }

    #[test]
    fn no_partial_groups() {
        let mut plan = Globals::default();
        plan.set("a", 1u32).unwrap();
        assert!(plan.extend([("b", 2u32), ("a", 2)]).is_err());
        assert!(plan.extend([("b", 2u32), ("b", 3)]).is_err());
        assert_eq!(plan.iter().len(), 1);
        plan.extend([("b", 2u32), ("a", 1), ("b", 2)]).unwrap();
        assert_eq!(plan.iter().len(), 2);
    }
}
