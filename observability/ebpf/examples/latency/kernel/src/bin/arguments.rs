//! Read every kind of event argument, for the guest test.

#![no_std]
#![no_main]

#[path = "../../../../guest/arguments/event.rs"]
mod event;

use event::Seen;
use rsl_ebpf::Text;
use rsl_ebpf::producer::context::{Context, FEntry};
use rsl_ebpf::producer::{KernelPtr, Ring, ThreadFilter, UserPtr};
use rsl_ebpf::producer::{
    fentry, fexit, global, kernel_size, map, syscall_enter, syscall_exit, syscall_result, tp_btf,
};

rsl_ebpf::object!(license: "GPL");

#[map]
static SEEN: Ring<Seen> = Ring::new(64 * 1024);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

fn send(program: u64, values: [i64; 4], text: Result<Text<32>, i64>) {
    let text = text.unwrap_or(Text::empty());
    let _ = SEEN.send(&Seen {
        program,
        values,
        text,
    });
}

#[syscall_enter(openat)]
fn open(dfd: i32, filename: UserPtr<u8>, flags: i32, mode: u16) {
    if OWNER.is_current() {
        let text = filename.read_text();
        let status = text.err().unwrap_or(0);
        send(0, [dfd.into(), flags.into(), mode.into(), status], text);
    }
}

#[syscall_exit(openat)]
fn opened(result: i64) {
    if OWNER.is_current() {
        let result = syscall_result(result);
        send(1, [result, 0, 0, 0], Ok(Text::empty()));
    }
}

#[syscall_enter(nanosleep)]
fn sleep(rqtp: UserPtr<[i64; 2]>) {
    if OWNER.is_current() {
        let [seconds, nanos] = rqtp.read().unwrap_or_else(|error| [error, error]);
        send(2, [seconds, nanos, 0, 0], Ok(Text::empty()));
    }
}

#[syscall_enter(execve)]
fn exec(_filename: UserPtr<u8>, argv: UserPtr<UserPtr<u8>>) {
    if OWNER.is_current() {
        // The addresses in the list are only as wide as those of the kernel.
        let first = if kernel_size!(list_head.next) == 4 {
            UserPtr::<u32>::from_address(argv.address())
                .read()
                .map(|address| UserPtr::from_address(address.into()))
        } else {
            argv.read()
        };
        send(3, [0; 4], first.and_then(UserPtr::read_text));
    }
}

#[tp_btf(task_rename)]
fn rename(_task: KernelPtr<u64>, comm: KernelPtr<u8>) {
    if OWNER.is_current() {
        send(4, [0; 4], comm.read_text());
    }
}

// The host attaches this to do_sys_openat2, whose last argument is a
// `struct open_how` in kernel memory: flags, mode and resolve.
#[fentry]
fn inner(_: Context<FEntry>, dfd: i32, filename: UserPtr<u8>, how: KernelPtr<[i64; 3]>) {
    if OWNER.is_current() {
        let [flags, mode, resolve] = how.read().unwrap_or_else(|error| [error; 3]);
        send(5, [dfd.into(), flags, mode, resolve], filename.read_text());
    }
}

#[fexit]
fn left(dfd: i32, _filename: UserPtr<u8>, _how: KernelPtr<[i64; 3]>, result: i32) {
    if OWNER.is_current() {
        send(6, [dfd.into(), result.into(), 0, 0], Ok(Text::empty()));
    }
}
