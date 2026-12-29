//! View packets, ring events, map values and files whose sizes are known only
//! when a program runs, copy between them, and encrypt a packet.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ops::{ControlFlow, Range};
use core::ptr::{NonNull, null};

use rsl_ebpf::fields::Name;
use rsl_ebpf::producer::bytes::{Bytes, Packet};
use rsl_ebpf::producer::context::{Classifier, Context, Syscall, TcxIngress, Verdict, Xdp};
use rsl_ebpf::producer::{
    Array, Held, KernelPtr, Owner, Ring, UserPtr, UserRing, each, field, lsm, map, rcu, syscall,
    task, tc, tcx_ingress, tp_btf, xdp,
};
use rsl_ebpf::{Kept, Plain, Text};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};

rsl_ebpf::object!(license: "GPL");

/// Error for a range outside of a view (`-E2BIG`).
const OUTSIDE: i64 = -7;

const MAGIC: [u8; 8] = *b"RSLBYTES";

#[map]
static EVENTS: Ring<[u8]> = Ring::new(1 << 16);

#[map]
static BUFFER: Array<[u8; 1024]> = Array::new(1);

/// Numbers from the host.
#[map]
static NUMBERS: UserRing<u64> = UserRing::new(4096);

/// Texts from the host.
#[map]
static TEXTS: UserRing<[u8]> = UserRing::new(4096);

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Header {
    kind: u32,
    len: u32,
}

#[syscall]
fn memory() {
    done(0, in_memory());
}

#[inline(always)]
fn in_memory() -> Checked {
    let buffer = some!(BUFFER.slot(0));
    good!(buffer.bytes(|bytes| bytes.set_all(0..1024, 0)));
    let result = buffer.bytes(|bytes| {
        bytes.write(1, &0x1122_3344u32)?;
        bytes.write(1020, &7u32)?;
        bytes.copy_from(100, bytes, 0..8)?;
        let part = bytes.part(100..108, |part| {
            part.write(5, &9u8)?;
            Ok((part.len(), part.read::<u32>(1)?, part.read::<u32>(5)))
        })?;
        Ok((
            bytes.len(),
            bytes.is_read_only(),
            bytes.read::<u32>(1020)?,
            bytes.read::<u8>(105)?,
            part,
        ))
    });
    let (len, fixed, last, changed, part) = good!(result);
    check!(len == 1024 && !fixed && last == 7 && changed == 9);
    check!(part.0 == 8 && part.1 == 0x1122_3344 && part.2 == Err(OUTSIDE));

    let refused = good!(buffer.bytes(|bytes| {
        Ok((
            bytes.read::<u32>(1021).err(),
            bytes.write(u64::MAX, &1u8).err(),
            // Before Linux 6.19 the kernel would see only the 5.
            bytes.read::<u32>((1 << 32) + 5).err(),
            bytes.set_all((1 << 32) + 5..(1 << 32) + 6, 1).is_err(),
            bytes.part(5..1025, |_| Ok(())).is_err(),
            bytes.part(Range { start: 9, end: 5 }, |_| Ok(())).is_err(),
            bytes.set_all(1000..1025, 1).is_err(),
            bytes.copy_from(1020, bytes, 0..8).is_err(),
            bytes
                .copy_from(0, bytes, Range { start: 9, end: 5 })
                .is_err(),
        ))
    }));
    check!(refused.0 == Some(OUTSIDE) && refused.1 == Some(OUTSIDE));
    check!(refused.2 == Some(OUTSIDE) && refused.3 && refused.4);
    check!(refused.5 && refused.6 && refused.7 && refused.8);
    Ok(())
}

#[syscall]
fn quiet() {
    done(10, quietly());
}

#[inline(always)]
fn quietly() -> Checked {
    good!(EVENTS.send_quietly_with(8, |event| event.write(0, &1u64)));
    Ok(())
}

#[syscall]
fn loud() {
    done(11, loudly());
}

#[inline(always)]
fn loudly() -> Checked {
    good!(EVENTS.send_and_wake_with(8, |event| event.write(0, &2u64)));
    Ok(())
}

/// Add numbers up to and including the first 100. Returns how many and the sum.
#[syscall]
fn add(ctx: Context<Syscall>) {
    let mut sum = 0;
    let count = NUMBERS.receive(|number| {
        sum += number;
        if number == 100 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    let count = match count {
        Ok(count) => i64::from(count),
        Err(code) => code,
    };
    ctx.output(&[count.cast_unsigned(), sum]);
}

/// Note the last number, in a closure that captures nothing.
#[syscall]
fn last() {
    let _ = NUMBERS.receive(|number| {
        notes::note(15, number);
        ControlFlow::Continue(())
    });
}

/// Send all texts back.
#[syscall]
fn echo() {
    done(14, back());
}

#[inline(always)]
fn back() -> Checked {
    let mut result = Ok(());
    good!(TEXTS.receive(|text| {
        let len = text.len();
        result = EVENTS.send_with(len as u32, |event| event.copy_from(0, text, 0..len));
        match result {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    }));
    good!(result);
    Ok(())
}

/// Takes the address and the length of bytes, and the address of a text.
#[syscall]
fn events(ctx: Context<Syscall>) {
    let [bytes, len, text] = ctx.input::<[u64; 3]>();
    done(
        1,
        send(
            UserPtr::from_address(bytes),
            len,
            UserPtr::from_address(text),
        ),
    );
}

#[inline(always)]
fn send(bytes: UserPtr<u8>, len: u64, text: UserPtr<u8>) -> Checked {
    let end = 8 + (len & 0xfff);
    #[allow(clippy::cast_possible_truncation)]
    let len = end as u32;
    good!(EVENTS.send_with(len, |event| {
        event.write(0, &Header { kind: 1, len })?;
        bytes.read_into(event, 8..end)
    }));
    good!(EVENTS.send_quietly_with(len, |event| {
        event.write(0, &Header { kind: 2, len })?;
        bytes.read_waiting_into(event, 8..end)
    }));
    let current = task::<u8>();
    good!(EVENTS.send_and_wake_with(len, |event| {
        event.write(0, &Header { kind: 3, len })?;
        bytes.read_task_into(current, event, 8..end)
    }));

    // Neither of these reaches the host.
    let failed = EVENTS.send_with(len, |event| {
        event.write(0, &Header { kind: 99, len })?;
        Err(-1)
    });
    check!(failed == Err(-1));
    let failed = EVENTS.send_with(len, |event| {
        event.write(0, &Header { kind: 98, len })?;
        UserPtr::<u8>::from_address(1).read_into(event, 8..end)
    });
    check!(failed.is_err());
    check!(EVENTS.send_with(1 << 17, |_| Ok(())).is_err());

    good!(EVENTS.send_with(64, |event| {
        event.set_all(0..64, 0)?;
        event.write(0, &Header { kind: 4, len: 64 })?;
        let first = text.read_text_into(event, 8..24)?;
        let second = text.read_text_waiting_into(event, 24..40)?;
        let third = text.read_task_text_into(current, event, 40..44)?;
        let name =
            KernelPtr::<u8>::from_address(current.at(field!(task_struct.comm: Text<16>)).address());
        let fourth = name.read_text_into(event, 44..60)?;
        name.read_into(event, 60..62)?;
        event.write(
            62,
            &[(first << 4 | second) as u8, (third << 4 | fourth) as u8],
        )
    }));
    Ok(())
}

/// Send as much of a packet as the third byte of its payload says.
#[tc]
fn packet(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(2, look(ctx));
    ctx.pass()
}

#[inline(always)]
fn look(ctx: Context<Classifier>) -> Checked {
    let result = ctx.bytes(|packet| {
        let len = packet.len();
        let payload = packet.part(42..len, |payload| {
            payload.write(0, &0xaau8)?;
            Ok((payload.len(), payload.read::<[u8; 2]>(0)?))
        })?;
        let first = u64::from(packet.read::<u8>(44)?) & 0x1f;
        EVENTS.send_with(first as u32 + 1, |event| {
            event.write(0, &5u8)?;
            event.copy_from(1, packet, 42..42 + first)
        })?;
        Ok((
            len,
            payload,
            packet.read::<u16>(12)?,
            packet.read::<u16>(63),
            packet.is_read_only(),
        ))
    });
    let (len, payload, kind, outside, fixed) = good!(result);
    check!(len == 64 && kind == 0x0800u16.to_be() && !fixed);
    check!(payload.0 == 22 && payload.1[0] == 0xaa);
    check!(outside == Err(OUTSIDE));

    // No XDP program ran before, so nothing is there.
    check!(good!(ctx.metadata(|bytes| Ok(bytes.is_empty()))));
    Ok(())
}

/// Takes a frame that needs more than one page.
#[xdp(frags)]
fn frame(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(3, pages(ctx));
    ctx.pass()
}

#[inline(always)]
fn pages(ctx: Context<Xdp>) -> Checked {
    let (len, last) = good!(ctx.bytes(|packet| {
        let len = packet.len();
        packet.write(len - 4, &1u32)?;

        // One of these is in two pages, wherever the first page ends.
        let mut result = Ok(());
        each(0..16, |step| {
            match packet.read::<[u8; 128]>(3000 + u64::from(step.cast_unsigned()) * 128) {
                Ok(value) if value[0] == 7 && value[127] == 7 => ControlFlow::Continue(()),
                Ok(_) => {
                    result = Err(-1);
                    ControlFlow::Break(())
                }
                Err(code) => {
                    result = Err(code);
                    ControlFlow::Break(())
                }
            }
        })?;
        result?;
        Ok((len, packet.read::<u32>(len - 4)?))
    }));
    check!(len == 9000 && last == 1);

    // A view does not notice that the frame gets shorter.
    let stale = good!(ctx.bytes(|packet| {
        ctx.adjust_end(-8)?;
        Ok((packet.len(), packet.read::<u64>(8990)))
    }));
    check!(stale.0 == 9000 && stale.1.is_err());
    good!(ctx.adjust_end(8));
    good!(ctx.bytes(|packet| packet.write(8992, &[7u8, 7, 7, 7, 1, 0, 0, 0])));
    Ok(())
}

/// Leave two numbers in front of the packets that the test sends.
#[xdp]
fn mark(ctx: Context<Xdp>) -> Verdict<Xdp> {
    if ctx.bytes(|frame| frame.read(42)) == Ok(MAGIC) {
        done(12, leave(ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn leave(ctx: Context<Xdp>) -> Checked {
    good!(ctx.adjust_metadata(-8));
    check!(ctx.write_metadata(0, &[3u32, 4]));
    Ok(())
}

#[tcx_ingress]
fn marked(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.bytes(|packet| packet.read(42)) == Ok(MAGIC) {
        done(13, numbers(ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn numbers(ctx: Context<TcxIngress>) -> Checked {
    let (len, first, second, outside) = good!(ctx.metadata(|data| {
        let first = data.read::<u32>(0)?;
        data.write(0, &(first + 6))?;
        let second = data.part(4..8, |part| part.read::<u32>(0))?;
        Ok((data.len(), first, second, data.read::<u32>(5)))
    }));
    check!(len == 8 && first == 3 && second == 4 && outside == Err(OUTSIDE));
    check!(ctx.metadata(|data| data.read::<u32>(0)) == Ok(9));
    Ok(())
}

#[tp_btf(netif_receive_skb)]
fn received(packet: KernelPtr<u8>) {
    // The network header comes first here.
    let result = Bytes::of_packet(packet, |packet| {
        let magic = packet.read::<[u8; 8]>(28)?;
        Ok((
            magic,
            packet.is_read_only() && packet.write(28, &0u8).is_err(),
        ))
    });
    if let Ok((MAGIC, refused)) = result {
        done(4, if refused { Ok(()) } else { Err(line!().into()) });
    }
}

/// Whether the file is open for reading. Linux warns about a program that
/// waits for the contents of another one.
#[inline(always)]
fn readable(file: KernelPtr<u8>) -> bool {
    file.get(field!(file.f_mode: u32))
        .is_ok_and(|mode| mode & 1 != 0)
}

#[lsm(file_post_open, sleepable)]
fn waiting(file: KernelPtr<u8>) -> i32 {
    open(5, file);
    0
}

#[lsm(file_open)]
fn quick(file: KernelPtr<u8>) -> i32 {
    open(6, file);
    0
}

#[inline(always)]
fn open(slot: u32, file: KernelPtr<u8>) {
    if !readable(file) {
        return;
    }
    let magic = Bytes::of_file(file, |bytes| bytes.read::<[u8; 8]>(0));
    if magic == Ok(MAGIC) {
        done(slot, contents(file, slot == 5));
    }
}

#[inline(always)]
fn contents(file: KernelPtr<u8>, waits: bool) -> Checked {
    let buffer = some!(BUFFER.slot(0));
    let result = Bytes::of_file(file, |bytes| {
        let copied = buffer.bytes(|to| {
            to.copy_from(0, bytes, 5000..5600)?;
            to.read::<u64>(592)
        })?;
        Ok((
            copied,
            bytes.read::<u64>(5592)?,
            bytes.read::<u8>(6000),
            // Pages have at most 65536 bytes.
            bytes.read::<u8>(65536),
        ))
    });
    let (copied, direct, end, outside) = good!(result);
    check!(copied == direct && direct == 0x0101_0101_0101_0101);
    check!(outside.is_err());

    // Only a program that waits asks the file for its size.
    check!(if waits { end.is_err() } else { end == Ok(0) });
    Ok(())
}

/// What the kernel needs for a [`Cipher`].
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Parameters {
    kind: [u8; 14],
    reserved: [u8; 2],
    algorithm: [u8; 128],
    key: [u8; 256],
    key_len: u32,
    tag_len: u32,
}

/// A key that is ready for use, as an example of a kernel type that the
/// library does not know.
struct Cipher(NonNull<c_void>);

impl Owner for Cipher {
    const TARGET: Name = Name::kernel("bpf_crypto_ctx");
}

// SAFETY: Both directions keep the pointer, and the drop releases it once.
unsafe impl Held for Cipher {
    type View = Key;

    #[inline(always)]
    fn into_raw(self) -> NonNull<c_void> {
        let raw = self.0;
        core::mem::forget(self);
        raw
    }

    #[inline(always)]
    unsafe fn from_raw(raw: NonNull<c_void>) -> Self {
        Self(raw)
    }

    #[inline(always)]
    unsafe fn view(raw: NonNull<c_void>) -> Key {
        Key(raw)
    }
}

impl Drop for Cipher {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value owns one reference.
        unsafe { bpf_crypto_ctx_release(self.0.as_ptr()) }
    }
}

/// A [`Cipher`] that a map keeps.
#[derive(Clone, Copy)]
struct Key(NonNull<c_void>);

unsafe extern "C" {
    fn bpf_crypto_ctx_create(from: *const c_void, size: u32, error: *mut i32) -> *mut c_void;
    fn bpf_crypto_ctx_acquire(cipher: *mut c_void) -> *mut c_void;
    fn bpf_crypto_ctx_release(cipher: *mut c_void);
    fn bpf_crypto_encrypt(
        cipher: *const c_void,
        from: *const c_void,
        to: *const c_void,
        start: *const c_void,
    ) -> i32;
    fn bpf_crypto_decrypt(
        cipher: *const c_void,
        from: *const c_void,
        to: *const c_void,
        start: *const c_void,
    ) -> i32;

    fn bpf_get_file_xattr(file: *mut c_void, name: *const c_char, to: *const c_void) -> i32;
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Keys {
    cipher: Kept<Cipher>,
}

#[map]
static KEYS: Array<Keys> = Array::new(1);

#[map]
static PARAMETERS: Array<Parameters> = Array::new(1);

#[syscall]
fn prepare() {
    done(7, make());
}

#[inline(always)]
fn make() -> Checked {
    let from = some!(PARAMETERS.slot(0));
    let mut error = 0;

    // SAFETY: The parameters have the size and the layout that the kernel
    // expects, and the error is a free place.
    let cipher = unsafe {
        bpf_crypto_ctx_create(
            from.as_ptr().cast(),
            size_of::<Parameters>() as u32,
            &raw mut error,
        )
    };
    let Some(cipher) = NonNull::new(cipher) else {
        return Err(u64::from(line!()) | u64::from(error.cast_unsigned()) << 32);
    };
    let keys = some!(KEYS.slot(0)).parts();
    drop(keys.cipher.replace(Cipher(cipher)));

    // Own the one in the map a second time.
    let shared = rcu(|| {
        let Key(cipher) = keys.cipher.load()?;

        // SAFETY: The section keeps the cipher alive.
        NonNull::new(unsafe { bpf_crypto_ctx_acquire(cipher.as_ptr()) })
    });
    drop(Cipher(some!(shared)));
    Ok(())
}

/// Encrypt sixteen bytes of the packet in place, and undo it in the buffer.
#[tc]
fn encrypt(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(8, crypt(ctx));
    ctx.pass()
}

#[inline(always)]
fn crypt(ctx: Context<Classifier>) -> Checked {
    let keys = some!(KEYS.slot(0)).parts();
    let buffer = some!(BUFFER.slot(0));
    let before = good!(ctx.load::<[u8; 16]>(42));
    let run = |block: &Bytes<Packet>| {
        rcu(|| {
            let Some(Key(cipher)) = keys.cipher.load() else {
                return Err(-1);
            };
            let from = block.as_ptr();

            // SAFETY: Both views are live, and the map keeps the cipher.
            let status = unsafe { bpf_crypto_encrypt(cipher.as_ptr(), from, from, null()) };
            if status != 0 {
                return Err(status.into());
            }
            buffer.bytes(|all| {
                all.part(0..16, |plain| {
                    // SAFETY: As above.
                    let status = unsafe {
                        bpf_crypto_decrypt(cipher.as_ptr(), from, plain.as_ptr(), null())
                    };
                    if status == 0 {
                        plain.read::<[u8; 16]>(0)
                    } else {
                        Err(status.into())
                    }
                })
            })
        })
    };
    let after = good!(ctx.bytes(|packet| packet.part(42..58, run)));
    check!(before == after);
    Ok(())
}

/// Read an attribute of a file with a function of the kernel that takes a
/// view.
#[lsm(file_post_open, sleepable)]
fn attribute(file: KernelPtr<u8>) -> i32 {
    if Bytes::of_file(file, |bytes| bytes.read::<[u8; 8]>(0)) == Ok(MAGIC) {
        done(9, label(file));
    }
    0
}

#[inline(always)]
fn label(file: KernelPtr<u8>) -> Checked {
    let buffer = some!(BUFFER.slot(0));
    let file = file.address() as *mut c_void;
    let text = good!(buffer.bytes(|to| {
        // SAFETY: The file is the parameter of this program, the name is
        // constant, and the view is live.
        let len = unsafe { bpf_get_file_xattr(file, c"user.rsl".as_ptr(), to.as_ptr()) };
        if len == 5 {
            to.read::<[u8; 5]>(0)
        } else {
            Err(len.into())
        }
    }));
    check!(text == *b"label");
    Ok(())
}
