//! Maps for one program only, and programs with a signature.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use crypto::digest::sha2::sha256::Sha256;

use crate::image::{self, Error, Prepared};
use crate::maps::Layout;
use crate::uapi::MapType;

/// Operation code of an instruction pair that loads 64 bits.
const LOAD: u8 = 0x18;

/// `BPF_PSEUDO_MAP_FD` and `BPF_PSEUDO_MAP_VALUE`: the instruction holds the
/// descriptor of a map.
const DESCRIPTORS: [u8; 2] = [1, 2];

/// `BPF_PSEUDO_BTF_ID`: the instruction loads the address of a variable of the
/// kernel or a module.
const VARIABLE: u8 = 3;

/// From a descriptor to `BPF_PSEUDO_MAP_IDX` or `BPF_PSEUDO_MAP_IDX_VALUE`:
/// the instruction holds the position in a list of descriptors.
const TO_INDEX: u8 = 4;

/// SHA-256 of the instructions of a program, as Linux computes it.
pub(super) type Owner = [u8; 32];

/// The keys that Linux checks a signature against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyring {
    /// Keys built into the kernel.
    Builtin,

    /// Those, and keys that they vouch for.
    Secondary,

    /// Keys of the machine's firmware, such as those for Secure Boot.
    Platform,

    /// Keys that the administrator chose for BPF programs, in the keyring
    /// `.bpf`. Needs Linux 7.4 and a kernel that was started with
    /// `bpf.keyring_unsealed=1`. The keyring works once it has a key and
    /// `keyctl restrict_keyring` has closed it for others. Such a kernel
    /// refuses [`User`](Self::User).
    Bpf,

    /// A keyring of the user, by the serial number that `keyctl` and
    /// `add_key` report. Negative numbers are the special keyrings of
    /// `linux/keyctl.h`, for example -3 for that of the session. This shows
    /// only that a holder of these keys signed the program.
    User(i32),
}

impl Keyring {
    /// The number that Linux wants. It takes 0 to 2 for its own keyrings.
    fn number(self) -> Option<u32> {
        match self {
            Self::Builtin => Some(0),
            Self::Secondary => Some(1),
            Self::Platform => Some(2),
            Self::Bpf => Some(u32::from_ne_bytes((-9i32).to_ne_bytes())),
            Self::User(0..=2) => None,
            Self::User(serial) => Some(u32::from_ne_bytes(serial.to_ne_bytes())),
        }
    }
}

/// A signature for [`Prepared::sign`].
#[derive(Clone, Debug)]
pub struct Signature {
    /// PKCS#7 in DER form.
    der: Vec<u8>,

    /// Keys to check it with.
    keyring: Keyring,
}

impl Signature {
    /// Use a detached PKCS#7 signature in DER form.
    pub fn new(der: impl Into<Vec<u8>>, keyring: Keyring) -> Self {
        Self {
            der: der.into(),
            keyring,
        }
    }
}

/// A program in the form that its signature covers.
#[derive(Clone, Debug)]
pub(crate) struct Sealed {
    /// Instructions that name maps by their position in `maps`.
    pub code: Vec<u8>,

    /// Names of the maps in the order of their first use.
    pub maps: Vec<String>,

    /// PKCS#7 in DER form.
    pub signature: Vec<u8>,

    /// Number of the keyring.
    pub keyring: u32,
}

/// Restrictions on the maps of a plan.
#[derive(Debug, Default)]
pub(super) struct Rights {
    /// The only program that may use a map.
    owners: BTreeMap<String, Owner>,

    /// Programs with a signature.
    pub sealed: BTreeMap<String, Sealed>,
}

impl Rights {
    /// The only program that may use this map.
    pub(super) fn owner(&self, map: &str) -> Option<&Owner> {
        self.owners.get(map)
    }

    /// Whether a signature covers the contents of this map.
    pub(super) fn is_signed(&self, map: &str) -> bool {
        self.sealed
            .values()
            .any(|program| program.maps.iter().any(|name| name == map))
    }

    /// Keep a map for one program.
    fn restrict(&mut self, map: &str, owner: Owner) -> Result<(), Error> {
        match self.owners.entry(map.into()) {
            Entry::Vacant(place) => {
                place.insert(owner);
                Ok(())
            }
            Entry::Occupied(place) if *place.get() == owner => Ok(()),
            Entry::Occupied(_) => Err(unfit(map, "cannot belong to two programs")),
        }
    }
}

impl Prepared<'_> {
    /// Let only this program use the map on subsequent loads. Linux compares
    /// the instructions of each program that names the map, and refuses the
    /// others when they are loaded.
    ///
    /// This does not keep processes away. One with enough privileges can still
    /// read and change the map with system calls. Needs Linux 6.18.
    ///
    /// # Errors
    ///
    /// Rejects absent maps, programs that do not use the map, and programs
    /// that use a variable of a kernel module, because their instructions
    /// change with each load. [`load`](Self::load) rejects a map that has a
    /// pin path, because Linux does not tell whether an existing map is
    /// exclusive.
    pub fn map_exclusive(&mut self, map: &str, program: &str) -> Result<&mut Self, Error> {
        if !self.inventory().maps.contains_key(map) {
            return Err(Error::Map(map.into()));
        }
        self.owner(map, program)?;
        self.exclusive.insert(map.into(), program.into());
        Ok(self)
    }

    /// The bytes that the signature of this program has to cover: its
    /// instructions, and then the initial contents of each map that it uses.
    ///
    /// They depend on the constants, and on the kernel if the program was bound
    /// for one and uses its types. A signature is good for exactly these bytes.
    /// Create a detached PKCS#7 signature in DER form without attributes, for
    /// example with
    /// `openssl smime -sign -binary -noattr -nocerts -outform DER`.
    ///
    /// # Errors
    ///
    /// Rejects absent programs, and those that Linux cannot take with a
    /// signature: with a map that is not an array of one value, with a
    /// `match` that became a jump table, with variables of the kernel, or with
    /// functions or variables of its modules.
    pub fn signing_bytes(&self, program: &str) -> Result<Vec<u8>, Error> {
        let (mut bytes, maps) = self.seal(program)?;
        for map in maps {
            let size = self.inventory().maps[&map].layout.value_size as usize;
            let end = bytes.len() + size;
            bytes.extend_from_slice(self.initial_value(&map).unwrap_or_default());
            bytes.resize(end, 0);
        }
        Ok(bytes)
    }

    /// Load this program with a signature of its
    /// [`signing_bytes`](Self::signing_bytes) on subsequent loads. Set
    /// everything else first. Linux checks the signature when it verifies the
    /// program.
    ///
    /// All maps of the program, among them its global variables, are then
    /// [exclusive](Self::map_exclusive), and only the program can still change
    /// them. If it did, it cannot be loaded again from the same object.
    /// Therefore no other program of the plan can share them. [`load`]
    /// refuses a second signed program that uses one, and Linux refuses an
    /// unsigned program that does.
    ///
    /// [`load`]: Self::load
    ///
    /// Needs Linux 6.18, and 7.3 for a program with maps.
    ///
    /// # Errors
    ///
    /// As for [`signing_bytes`](Self::signing_bytes). Also rejects an empty
    /// signature, and 0, 1 and 2 as [`Keyring::User`], which mean the kernel's
    /// own keyrings.
    pub fn sign(&mut self, program: &str, signature: Signature) -> Result<&mut Self, Error> {
        self.seal(program)?;
        if signature.keyring.number().is_none() {
            return Err(Error::Invalid("serial number of a keyring"));
        }
        if signature.der.is_empty() {
            return Err(Error::Invalid("empty signature"));
        }
        self.signatures.insert(program.into(), signature);
        Ok(self)
    }

    /// Check all restrictions and work out what Linux has to know.
    pub(super) fn rights(&self) -> Result<Rights, Error> {
        let mut rights = Rights::default();
        for (name, signature) in &self.signatures {
            let (code, maps) = self.seal(name)?;
            let owner = digest(&code)?;
            for map in &maps {
                rights.restrict(map, owner)?;
            }
            let sealed = Sealed {
                code,
                maps,
                signature: signature.der.clone(),
                keyring: signature
                    .keyring
                    .number()
                    .ok_or(Error::Invalid("serial number of a keyring"))?,
            };
            rights.sealed.insert(name.clone(), sealed);
        }
        for (map, program) in &self.exclusive {
            // The signed form of the program already owns its maps.
            if !self.signatures.contains_key(program) {
                rights.restrict(map, self.owner(map, program)?)?;
            }
        }
        for map in rights.owners.keys() {
            if self.pins.contains_key(map) {
                return Err(unfit(map, "cannot be both exclusive and pinned"));
            }
        }
        Ok(rights)
    }

    /// Hash of a program that uses this map.
    fn owner(&self, map: &str, program: &str) -> Result<Owner, Error> {
        let code = self.named(program)?;
        if !code.map_relocations().any(|(_, name)| name == map) {
            return Err(unfit(program, "does not use this map"));
        }
        if !code.module_variables().is_empty() {
            return Err(unfit(program, "uses a variable of a kernel module"));
        }
        digest(code.instructions())
    }

    fn named(&self, program: &str) -> Result<&image::Program, Error> {
        self.programs
            .get(program)
            .map(AsRef::as_ref)
            .ok_or_else(|| Error::Program(program.into()))
    }

    /// Instructions with positions of maps, and the maps in that order.
    fn seal(&self, program: &str) -> Result<(Vec<u8>, Vec<String>), Error> {
        let code = self.named(program)?;
        if code.jump_tables().len() > 0 {
            return Err(unfit(program, "has a jump table, so it cannot be signed"));
        }
        if !code.modules().is_empty() || !code.module_variables().is_empty() {
            return Err(unfit(
                program,
                "uses a kernel module, so it cannot be signed",
            ));
        }
        let mut bytes = code.instructions().to_vec();
        if loads(&bytes).any(|(_, source)| source == VARIABLE) {
            return Err(unfit(
                program,
                "uses the address of a variable or function of the kernel, so it cannot be signed",
            ));
        }
        let mut maps = Vec::<String>::new();
        for (index, map) in code.map_relocations() {
            let position = maps.iter().position(|name| name == map);
            let position = position.unwrap_or_else(|| {
                maps.push(map.into());
                maps.len() - 1
            });
            let position = u32::try_from(position).map_err(|_| Error::Limit("maps"))?;
            let at = index as usize * 8;
            let source = image::src(bytes[at + 1]) + TO_INDEX;
            image::set_src(&mut bytes[at + 1], source);
            bytes[at + 4..at + 8].copy_from_slice(&position.to_ne_bytes());
        }
        for map in &maps {
            let declaration = &self.inventory().maps[map];
            if !is_signable(declaration.layout) {
                return Err(unfit(
                    map,
                    "is not an array of one value, as a signature needs",
                ));
            }
            if !super::expected_fields(self, declaration).is_empty() {
                return Err(unfit(
                    map,
                    "holds a lock, timer or pointer, so it cannot be signed",
                ));
            }
        }
        Ok((bytes, maps))
    }
}

/// Linux can only cover the first value of an array.
fn is_signable(layout: Layout) -> bool {
    layout.kind == MapType::Array.number() && layout.max_entries == 1
}

fn unfit(name: &str, reason: &'static str) -> Error {
    Error::Unfit {
        name: name.into(),
        reason,
    }
}

/// Byte offsets and source registers of the instructions that load 64 bits.
fn loads(code: &[u8]) -> impl Iterator<Item = (usize, u8)> + '_ {
    let mut next = 0;
    std::iter::from_fn(move || {
        while next < code.len() {
            let at = next;
            let wide = code[at] == LOAD;
            next += if wide { 16 } else { 8 };
            if wide {
                return Some((at, image::src(code[at + 1])));
            }
        }
        None
    })
}

/// SHA-256 of a program without its descriptors of maps, which differ from
/// load to load. Linux does the same.
fn digest(code: &[u8]) -> Result<Owner, Error> {
    let mut bytes = code.to_vec();
    for (at, source) in loads(code) {
        if DESCRIPTORS.contains(&source) {
            bytes[at + 4..at + 8].fill(0);
            bytes[at + 12..at + 16].fill(0);
        }
    }
    let hash = Sha256::digest(&bytes).map_err(|_| Error::Limit("instructions"))?;
    Ok(hash.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_ignores_only_descriptors_of_maps() {
        let mut code = [0; 32];
        code[0] = LOAD;
        code[24] = 0x95;
        for (source, ignored) in [(1, true), (2, true), (3, false), (5, false), (6, false)] {
            image::set_src(&mut code[1], source);
            for at in [4, 12] {
                let before = digest(&code).unwrap();
                code[at] += 1;
                assert_eq!(digest(&code).unwrap() == before, ignored, "{source} {at}");
            }
        }
    }

    #[test]
    fn only_serials_outside_the_kernels_own_numbers_name_a_user_keyring() {
        assert_eq!(Keyring::User(-3).number(), Some(u32::MAX - 2));
        assert_eq!(Keyring::User(3).number(), Some(3));
        for own in 0..=2 {
            assert_eq!(Keyring::User(own).number(), None);
        }
        assert_eq!(Keyring::Bpf.number(), Some(u32::MAX - 8));
    }
}
