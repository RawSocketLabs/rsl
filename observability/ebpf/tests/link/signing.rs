//! The bytes that a signature covers, and what cannot have one.

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Error, Image};
use rsl_ebpf::loader::{Keyring, Signature};

use super::elf::{fixture, instruction};

#[test]
fn a_signature_covers_the_instructions_and_then_the_data_in_order_of_use() {
    let bytes = fixture(1, 0, false, 1);
    let image = Image::parse(&bytes).unwrap();
    let mut globals = Globals::default();
    globals.set("SAMPLE", 42u64).unwrap();
    let mut plan = image.bind(&globals).unwrap();
    assert!(matches!(
        plan.signing_bytes("first"),
        Err(Error::Unfit { name, .. }) if name == "CONFIG"
    ));

    plan.map_max_entries("CONFIG", 1).unwrap();
    let signed = plan.signing_bytes("first").unwrap();
    let (_, first) = plan.programs().next().unwrap();
    let mut code = first.instructions().to_vec();

    // Both forms that name a map by its descriptor become the forms that name
    // it by position. The offset into the second map stays.
    code[..8].copy_from_slice(&instruction(0x18, 5, 0));
    code[48..56].copy_from_slice(&instruction(0x18, 6, 1));
    let config = [0; 8];
    let constants = [[0; 8], 42u64.to_ne_bytes()].concat();
    assert_eq!(signed, [&code[..], &config, &constants].concat());
}

#[test]
fn a_plan_refuses_signatures_that_linux_could_never_accept() {
    let bytes = fixture(1, 0, false, 1);
    let mut plan = Image::parse(&bytes)
        .unwrap()
        .bind(&Globals::default())
        .unwrap();
    let signature = |der: &[u8], keyring| Signature::new(der, keyring);
    assert!(matches!(
        plan.sign("absent", signature(&[1], Keyring::Builtin)),
        Err(Error::Program(_))
    ));
    assert!(matches!(
        plan.sign("second", signature(&[], Keyring::Builtin)),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        plan.sign("second", signature(&[1], Keyring::User(2))),
        Err(Error::Invalid(_))
    ));
    plan.sign("second", signature(&[1], Keyring::User(3)))
        .unwrap();
}
