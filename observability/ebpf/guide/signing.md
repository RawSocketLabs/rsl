# Sign a program

A signature lets the kernel check who made a program before it runs. RSL can
also reserve a map for one program, which signatures build on.

## Keep a map for one program

```rust,no_run
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Object;

fn load(bytes: &[u8]) -> Result<Object, Box<dyn std::error::Error>> {
    let mut plan = Image::parse(bytes)?.bind(&Globals::default())?;
    plan.map_exclusive("SESSIONS", "count_sessions")?;
    Ok(plan.load()?)
}
```

Linux keeps a hash of the program's instructions with the map. It refuses
programs with other instructions that name the map: `program's hash doesn't
match map's excl_prog_hash`. This needs Linux 6.18.

The map is not secret. A process with enough privileges can still read and
change it with system calls. An exclusive map cannot have a pin path in the
plan, because Linux does not tell whether an existing map is exclusive.

## Sign

The signature covers exact bytes: the instructions as they are loaded, and the
initial contents of the program's maps. Write them to a file:

```console
cargo run -p rsl-ebpf --features loader --example sign -- app.o entry > entry.bytes
```

[The example](../examples/sign.rs) only calls `signing_bytes`. Set the same
global variables there as in the application. Then sign the file, on another
machine if the key lives there:

```console
openssl smime -sign -binary -noattr -nocerts -md sha256 \
    -in entry.bytes -signer signer.crt -inkey signer.pem \
    -outform DER -out entry.p7s
```

Give the result to the loader:

```rust,no_run
use rsl_ebpf::image::Prepared;
use rsl_ebpf::loader::{Keyring, Object, Signature};

fn load(mut plan: Prepared<'_>, der: &[u8]) -> Result<Object, Box<dyn std::error::Error>> {
    plan.sign("entry", Signature::new(der, Keyring::Secondary))?;
    let mut object = plan.load()?;

    // Linux checks the signature here.
    object.program_mut("entry").ok_or("no such program")?.load()?;
    Ok(object)
}
```

| Linux says | Meaning |
|---|---|
| `EPERM` | The kernel was started for [the keyring `.bpf`](#choose-a-keyring) and refuses `Keyring::User` |
| `ENOKEY` | The keyring has no key for this signature |
| `EKEYREJECTED` | The program or its data differ from what was signed, or the program has maps and the kernel is older than 7.3 |
| `EINVAL` | No such keyring |
| `E2BIG` | The kernel is older than 6.18. For a program with maps, creating them already fails with `EINVAL` |

### Choose a keyring

| `Keyring` | Keys |
|---|---|
| `Builtin` | Those built into the kernel |
| `Secondary` | Those, and keys that they vouch for |
| `Platform` | Those of the machine's firmware |
| `User(serial)` | Any keyring that the process may search, for example one it made |
| `Bpf` | Those that the administrator chose for BPF programs, from Linux 7.4 |

The last one is closed unless the kernel starts with `bpf.keyring_unsealed=1`.
Then add the certificates to the keyring `.bpf` and close it with
`keyctl restrict_keyring`. It works only after that. Such a kernel refuses every
signature that names a keyring of a user.

A signature alone protects nothing, because Linux still loads programs without
one. Whoever runs the machine has to forbid those, with a security module.

## What can be signed

| A program with | Can be signed |
|---|---|
| No maps | Since Linux 6.18 |
| Global variables, and arrays of one value | Since Linux 7.3 |
| Other maps, such as hash maps and rings | No |
| Locks, timers or pointers in its maps | No |
| Variables of the kernel, functions or variables of its modules, or a `match` that became a jump table | No |

- **The data starts as signed.** RSL freezes the maps, so only the program can
  change them. The host can still read them. If the program changed its data,
  it cannot be loaded again from the same object. Load the plan again.
- **The data belongs to one program.** No other program of the object can use
  the maps of a signed program, which includes the section with its global
  variables. The load fails if one does.
- **One signature for each result.** RSL fills in the places of kernel fields
  before loading. A program that reads kernel structures can therefore need
  another signature for another kernel. For those, write the bytes with
  `bind_for` and the type information of the target.

## Try it

```console
uv run --no-project python observability/ebpf/guest.py --signing
```

The runner makes a key with `openssl` and signs two programs. The
[guest](../examples/guest/signing.rs) loads them, and checks that Linux refuses
a changed constant, changed data and a keyring without the key.
`--signing --bpf-keyring` checks the keyring `.bpf` on Linux 7.4.
