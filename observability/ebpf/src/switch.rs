//! Crash-consistent two-slot replacement of a set of tail-call targets.
//!
//! Writers must serialize staging and activation. A dispatcher looks up
//! word 0 once per event to select a complete generation. Words 1 and 2
//! are generation IDs (zero means unsealed), words 3 and 4 are application
//! fingerprints of each slot's installed program IDs. The old slot remains
//! available for rollback after the one-word switch.
//!
//! Fingerprints detect accidental mismatches. They do not provide
//! authorization or replace validation of each pinned map's identity.

use core::fmt;

/// The only legal indices in a two-entry target table.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[repr(u32)]
pub enum Slot {
    /// Initial generation.
    First = 0,

    /// Alternate generation.
    Second = 1,
}

impl Slot {
    /// Index in a program table.
    #[must_use]
    pub const fn index(self) -> u32 {
        self as u32
    }

    fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }

    fn version(self) -> u32 {
        1 + self.index()
    }

    fn proof(self) -> u32 {
        3 + self.index()
    }
}

/// A protocol violation. Storage and verifier errors retain their own types.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Fault {
    /// Selector outside of the two installed slots.
    Selector,

    /// The caller tried to install the reserved invalid generation.
    ZeroId,

    /// The candidate is incomplete or different from the expected generation.
    Unsealed,

    /// Installed program IDs changed after the generation was sealed.
    Changed,

    /// Initialization requires a fresh control table.
    Initialized,
}

impl Fault {
    /// Stable explanation suitable for wrapping in a loader error.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Selector => "invalid active slot",
            Self::ZeroId => "reserved zero generation ID",
            Self::Unsealed => "staged programs changed",
            Self::Changed => "program table changed",
            Self::Initialized => "control table already initialized",
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for Fault {}

/// Storage operations. Each write must be atomic and visible in program
/// order. An error must stop the caller from issuing subsequent writes.
pub trait Control {
    /// The caller's combined storage and policy error.
    type Error: From<Fault>;

    /// Read one of the five words.
    ///
    /// # Errors
    ///
    /// Returns the backing store error when the word is unavailable.
    fn read(&self, index: u32) -> Result<u64, Self::Error>;
    /// Write one of the five words.
    ///
    /// # Errors
    ///
    /// Returns the backing store error if the word cannot be updated atomically.
    fn write(&mut self, index: u32, value: u64) -> Result<(), Self::Error>;
    /// Recompute the proof from the actual installed targets, in stable
    /// order. Fail on any required table or target that cannot be read.
    ///
    /// # Errors
    ///
    /// Returns an error if any required target or table cannot be inspected.
    fn fingerprint(&self, slot: Slot) -> Result<u64, Self::Error>;
}

fn selected<C: Control>(control: &C) -> Result<Slot, C::Error> {
    match control.read(0)? {
        0 => Ok(Slot::First),
        1 => Ok(Slot::Second),
        _ => Err(Fault::Selector.into()),
    }
}

fn matches<C: Control>(control: &C, slot: Slot) -> Result<bool, C::Error> {
    Ok(control.read(slot.proof())? == control.fingerprint(slot)?)
}

fn seal<C: Control>(control: &mut C, slot: Slot, id: u64) -> Result<(), C::Error> {
    let proof = control.fingerprint(slot)?;
    control.write(slot.proof(), proof)?;
    control.write(slot.version(), id)
}

/// Seal the first set after all of its target tables have been populated.
///
/// # Errors
///
/// Rejects a zero ID, invalid selector or initialized slot. Propagates storage and
/// fingerprint errors.
pub fn initialize<C: Control>(control: &mut C, id: u64) -> Result<(), C::Error> {
    if id == 0 {
        return Err(Fault::ZeroId.into());
    }
    if selected(control)? != Slot::First || control.read(1)? != 0 || control.read(2)? != 0 {
        return Err(Fault::Initialized.into());
    }
    seal(control, Slot::First, id)
}

/// Identify the active generation only if its table proof still matches.
///
/// # Errors
///
/// Reports an invalid selector, an unsealed or changed generation, or a failed storage
/// read or fingerprint.
pub fn current<C: Control>(control: &C) -> Result<u64, C::Error> {
    let slot = selected(control)?;
    let id = control.read(slot.version())?;
    if id == 0 {
        return Err(Fault::Unsealed.into());
    }
    if !matches(control, slot)? {
        return Err(Fault::Changed.into());
    }
    Ok(id)
}

/// Populate the inactive slot, returning true when installation was needed.
/// Immediately before the first possible target write the candidate ID is
/// cleared. An interrupted install can never make that slot selectable.
/// A previously verified copy of the requested generation is reusable.
/// The callback may update only the supplied slot's targets. It borrows
/// the same control that will read them back to seal the new generation.
///
/// # Errors
///
/// Fails for a zero ID, invalid selector or unsuccessful read, installation, fingerprint
/// or write. The active slot is unchanged.
pub fn stage<C: Control>(
    control: &mut C,
    id: u64,
    install: impl FnOnce(&mut C, Slot) -> Result<(), C::Error>,
) -> Result<bool, C::Error> {
    if id == 0 {
        return Err(Fault::ZeroId.into());
    }
    let slot = selected(control)?.other();
    if control.read(slot.version())? == id && matches(control, slot)? {
        return Ok(false);
    }
    control.write(slot.version(), 0)?;
    install(control, slot)?;
    seal(control, slot, id)?;
    Ok(true)
}

/// Verify the candidate once more and publish it with a single selector
/// write. Supplying the previous generation ID rolls back the same way.
///
/// # Errors
///
/// Rejects a zero ID, an invalid selector or an unsealed or changed candidate. Propagates
/// storage and fingerprint errors.
pub fn activate<C: Control>(control: &mut C, id: u64) -> Result<(), C::Error> {
    if id == 0 {
        return Err(Fault::ZeroId.into());
    }
    let slot = selected(control)?.other();
    if control.read(slot.version())? != id {
        return Err(Fault::Unsealed.into());
    }
    if !matches(control, slot)? {
        return Err(Fault::Changed.into());
    }
    control.write(0, u64::from(slot.index()))
}

#[cfg(test)]
mod tests;
