//! Load the object `signing` with signatures that the runner made, and keep a
//! map for one of its programs.

use std::ffi::CStr;
use std::fs;
use std::io::{self, Write};

use crypto::digest::sha2::sha256::Sha256;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{self, Image, Prepared};
use rsl_ebpf::loader::{self, Array, HashMap, Keyring, Object, Signature, Update};
use rsl_ebpf::program::ProgramError;

use super::Result;

/// `KEY_SPEC_PROCESS_KEYRING`.
pub(super) const PROCESS: i32 = -2;

pub(super) fn run() -> Result<()> {
    let bytes = fs::read("/signing.o")?;
    let image = Image::parse(&bytes)?;
    exclusive(image.bind(&Globals::default())?)?;
    if open_keyring() {
        chosen(&image)?;
    } else {
        signed(&image)?;
    }
    writeln!(io::stdout(), "signed programs and exclusive maps work")?;
    Ok(())
}

/// The error number and log of a refused program.
fn refusal(object: &mut Object, name: &str) -> Result<(Option<i32>, String)> {
    let program = object.program_mut(name).ok_or("missing program")?;
    match program.load() {
        Err(ProgramError::Verify { source, .. }) => Ok((source.source.raw_os_error(), source.log)),
        other => Err(format!("{name} was not refused: {other:?}").into()),
    }
}

/// Load a program, run it and return its result.
fn call(object: &mut Object, name: &str) -> Result<u32> {
    let program = object.program_mut(name).ok_or("missing program")?;
    program
        .load()
        .map_err(|error| format!("loading {name}: {error}"))?;
    Ok(program.fd()?.run(&mut [])?)
}

fn exclusive(mut plan: Prepared<'_>) -> Result<()> {
    assert!(matches!(
        plan.map_exclusive("VAULT", "answer"),
        Err(image::Error::Unfit { .. })
    ));
    assert!(matches!(
        plan.map_exclusive("VAULT", "nobody"),
        Err(image::Error::Program(_))
    ));
    plan.map_exclusive("VAULT", "reader")?;
    let mut object = plan.load()?;
    let vault: HashMap<u32, u64> = object
        .map("VAULT")
        .ok_or("missing map")?
        .clone()
        .try_into()?;
    vault.update(&1, &77, Update::Any)?;
    assert_eq!(call(&mut object, "reader")?, 77);
    let (error, log) = refusal(&mut object, "thief")?;
    assert_eq!(error, Some(libc::EACCES));
    assert!(log.contains("excl_prog_hash"), "{log}");

    // The instructions decide, so another descriptor makes no difference.
    let mut second = plan.load()?;
    assert_eq!(call(&mut second, "reader")?, 0);

    plan.map_pin_path("VAULT", "/sys/fs/bpf/vault")?;

    // A pin hides whether a map is exclusive.
    assert!(matches!(
        plan.load(),
        Err(loader::Error::Restriction(image::Error::Unfit { .. }))
    ));
    Ok(())
}

/// Add a key and return its serial number.
pub(super) fn add_key(kind: &CStr, name: &CStr, payload: &[u8], ring: i32) -> io::Result<i32> {
    // SAFETY: Both names end in a zero byte and Linux reads the live payload
    // with its length.
    let serial = unsafe {
        libc::syscall(
            libc::SYS_add_key,
            kind.as_ptr(),
            name.as_ptr(),
            payload.as_ptr(),
            payload.len(),
            ring,
        )
    };
    i32::try_from(serial)
        .ok()
        .filter(|&serial| serial > 0)
        .ok_or_else(io::Error::last_os_error)
}

fn signed(image: &Image<'_>) -> Result<()> {
    let trusted = add_key(c"keyring", c"rsl", &[], PROCESS)?;
    let empty = add_key(c"keyring", c"rsl-empty", &[], PROCESS)?;
    add_key(c"asymmetric", c"signer", &fs::read("/signer.der")?, trusted)?;
    let advance = fs::read("/advance.p7s")?;
    let answer = fs::read("/answer.p7s")?;
    let with = |keyring| Signature::new(advance.clone(), keyring);

    let mut plan = image.bind(&Globals::default())?;
    assert!(plan.sign("advance", with(Keyring::User(1))).is_err());
    assert!(
        plan.signing_bytes("reader").is_err(),
        "a hash map has no signature"
    );
    plan.sign("advance", with(Keyring::User(trusted)))?
        .sign("answer", Signature::new(answer, Keyring::User(trusted)))?;
    let mut object = plan.load()?;
    assert_eq!(call(&mut object, "answer")?, 42);
    assert_eq!(call(&mut object, "advance")?, 5);
    assert_eq!(
        object
            .program("advance")
            .ok_or("missing")?
            .fd()?
            .run(&mut [])?,
        10
    );
    let total: Array<u64> = object
        .map("TOTAL")
        .ok_or("missing map")?
        .clone()
        .try_into()?;
    assert_eq!(total.get(0)?, 10);
    assert!(total.set(0, &0).is_err(), "only the program can change it");
    let hash = Sha256::digest(10u64.to_ne_bytes())?.into_bytes();
    assert_eq!(total.map().content_hash()?, hash);

    // The signature covers the total of the start, which is gone.
    object.unload();
    refused(&mut object, libc::EKEYREJECTED)?;

    for keyring in [Keyring::User(empty), Keyring::Builtin, Keyring::Secondary] {
        plan.sign("advance", with(keyring))?;
        refused(&mut plan.load()?, libc::ENOKEY)?;
    }
    let mut globals = Globals::default();
    globals.set("STEP", 6u32)?;
    let mut plan = image.bind(&globals)?;
    plan.sign("advance", with(Keyring::User(trusted)))?;
    refused(&mut plan.load()?, libc::EKEYREJECTED)
}

/// Did the kernel start with a keyring `.bpf` that still takes keys? It then
/// refuses signatures with the keyrings of users.
fn open_keyring() -> bool {
    fs::read_to_string("/sys/module/bpf/parameters/keyring_unsealed")
        .is_ok_and(|value| value.trim() == "Y")
}

/// Trust a key for all programs of the machine, and no other keys from then on.
fn chosen(image: &Image<'_>) -> Result<()> {
    /// `KEY_SPEC_BPF_KEYRING`.
    const RING: i32 = -9;

    /// `KEYCTL_RESTRICT_KEYRING`.
    const RESTRICT: libc::c_int = 29;

    let key = fs::read("/signer.der")?;
    add_key(c"asymmetric", c"signer", &key, RING)?;
    let mut plan = image.bind(&Globals::default())?;
    let signature = Signature::new(fs::read("/advance.p7s")?, Keyring::Bpf);
    plan.sign("advance", signature)?;

    // Linux uses the keyring only once nobody can add keys.
    refused(&mut plan.load()?, libc::ENOKEY)?;
    let none = std::ptr::null::<libc::c_char>();

    // SAFETY: Without a type and a rule, Linux takes no more keys at all.
    let status = unsafe { libc::syscall(libc::SYS_keyctl, RESTRICT, RING, none, none) };
    if status != 0 {
        return Err(io::Error::last_os_error().into());
    }
    assert!(add_key(c"asymmetric", c"other", &key, RING).is_err());
    assert_eq!(call(&mut plan.load()?, "advance")?, 5);

    let ring = add_key(c"keyring", c"rsl", &[], PROCESS)?;
    let signature = Signature::new(fs::read("/advance.p7s")?, Keyring::User(ring));
    plan.sign("advance", signature)?;
    refused(&mut plan.load()?, libc::EPERM)?;
    writeln!(io::stdout(), "the keyring .bpf works")?;
    Ok(())
}

fn refused(object: &mut Object, expected: i32) -> Result<()> {
    let (error, log) = refusal(object, "advance")?;
    if error != Some(expected) {
        return Err(format!("expected error {expected}, got {error:?}: {log}").into());
    }
    Ok(())
}
