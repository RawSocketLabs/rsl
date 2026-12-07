//! **heartbeat** — a device status report combining three directives at once: `#[bitflags]`
//! status bits, a `map` to a typed voltage, and an `if` field gated by a **flag** (a third `if`
//! driver, after `conditional`'s bit-test and `versioned`'s version compare). A fault code rides
//! along only when the `FAULT` flag is set.
//!
//! Run with: `cargo run -p bitsandbytes --example heartbeat`

use bnb::{bin, bitflags};

/// Device state flags packed into one byte.
#[bitflags(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Status {
    /// Device reports it is online.
    online: bool,

    /// Battery is charging.
    charging: bool,

    /// A fault code is present in this heartbeat.
    fault: bool,

    /// Device reports a low battery.
    low_battery: bool,
}

/// Tenths of a volt on the wire (`u16`), a typed `DeciVolts` in memory — bridged by `map`.
#[derive(Debug, PartialEq, Clone, Copy)]
struct DeciVolts(f32);

/// Device status report with a flag-selected fault code.
#[bin(big)]
#[derive(Debug, PartialEq, Clone)]
struct Heartbeat {
    /// Identifier of the reporting device.
    device_id: u16,

    /// Device state at the time of the report.
    status: Status,

    /// Supply voltage in volts, encoded in tenths of a volt.
    #[br(map = |raw: u16| DeciVolts(f32::from(raw) / 10.0))]
    #[bw(map = encode_voltage)]
    voltage: DeciVolts,

    // Present only when the FAULT flag is set — `if` reads the decoded `status` local.
    /// Diagnostic value included when the fault flag is set.
    #[br(if(status.contains(Status::FAULT)))]
    fault_code: Option<u16>,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Quantize/saturate to unsigned decivolts.
#[allow(clippy::trivially_copy_pass_by_ref)] // The wire-map callback borrows the field.
fn encode_voltage(v: &DeciVolts) -> u16 {
    (v.0 * 10.0) as u16
}

#[allow(clippy::print_stdout)] // This CLI demo intentionally prints its observable results.
fn main() {
    // Healthy: no fault flag, so no fault code on the wire.
    let ok = Heartbeat {
        device_id: 0x0042,
        status: Status::ONLINE | Status::CHARGING,
        voltage: DeciVolts(12.5),
        fault_code: None,
    };
    let bytes = ok.to_bytes().unwrap();
    println!("{ok:#?}");
    println!("  -> {} bytes  {bytes:02x?}", bytes.len());
    assert_eq!(Heartbeat::decode_exact(&bytes).unwrap(), ok);

    // Faulted: the FAULT flag pulls in a fault code.
    let faulted = Heartbeat {
        device_id: 0x0043,
        status: Status::ONLINE | Status::FAULT,
        voltage: DeciVolts(9.5),
        fault_code: Some(0x0102),
    };
    let bytes = faulted.to_bytes().unwrap();
    println!("{faulted:#?}");
    println!("  -> {} bytes  {bytes:02x?}", bytes.len());
    assert_eq!(Heartbeat::decode_exact(&bytes).unwrap(), faulted);

    println!("all checks passed");
}
