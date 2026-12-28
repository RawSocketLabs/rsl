//! Call functions of the kernel that have no safe form here, at least one
//! for each way in which the verifier treats them.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use rsl_ebpf::producer::{KernelPtr, field, rcu, syscall};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

type Mask = *mut c_void;

unsafe extern "C" {
    fn bpf_cpumask_create() -> Mask;
    fn bpf_cpumask_acquire(mask: Mask) -> Mask;
    fn bpf_cpumask_release(mask: Mask);
    fn bpf_cpumask_set_cpu(cpu: u32, mask: Mask);
    fn bpf_cpumask_clear_cpu(cpu: u32, mask: Mask);
    fn bpf_cpumask_test_cpu(cpu: u32, mask: Mask) -> bool;
    fn bpf_cpumask_test_and_set_cpu(cpu: u32, mask: Mask) -> bool;
    fn bpf_cpumask_test_and_clear_cpu(cpu: u32, mask: Mask) -> bool;
    fn bpf_cpumask_first(mask: Mask) -> u32;
    fn bpf_cpumask_first_zero(mask: Mask) -> u32;
    fn bpf_cpumask_weight(mask: Mask) -> u32;
    fn bpf_cpumask_empty(mask: Mask) -> bool;

    fn bpf_strcmp(one: *const c_char, other: *const c_char) -> i32;
    fn bpf_strlen(text: *const c_char) -> i32;
    fn bpf_strchr(text: *const c_char, byte: c_char) -> i32;
    fn bpf_strstr(text: *const c_char, part: *const c_char) -> i32;

    fn bpf_iter_bits_new(state: *mut [u64; 2], words: *const u64, count: u32) -> i32;
    fn bpf_iter_bits_next(state: *mut [u64; 2]) -> *mut i32;
    fn bpf_iter_bits_destroy(state: *mut [u64; 2]);
    fn bpf_iter_task_new(state: *mut [u64; 3], task: *const c_void, flags: u32) -> i32;
    fn bpf_iter_task_next(state: *mut [u64; 3]) -> *mut c_void;
    fn bpf_iter_task_destroy(state: *mut [u64; 3]);

    fn bpf_lookup_system_key(id: u64) -> *mut c_void;
    fn bpf_key_put(key: *mut c_void);
    fn bpf_throw(cookie: u64);
}

/// Hold a set of processors twice and change it.
#[syscall]
fn masks() {
    done(0, processors());
}

#[inline(always)]
fn processors() -> Checked {
    // SAFETY: The mask is not null, and each reference is released once.
    unsafe {
        let mask = some!(NonNull::new(bpf_cpumask_create())).as_ptr();
        let empty = bpf_cpumask_empty(mask) && bpf_cpumask_first_zero(mask) == 0;
        bpf_cpumask_set_cpu(1, mask);
        let first = bpf_cpumask_first(mask) == 1 && bpf_cpumask_test_cpu(1, mask);
        let swapped = !bpf_cpumask_test_and_set_cpu(0, mask) && bpf_cpumask_weight(mask) == 2;
        let cleared = bpf_cpumask_test_and_clear_cpu(0, mask);
        bpf_cpumask_clear_cpu(1, mask);
        let second = bpf_cpumask_acquire(mask);
        let last = bpf_cpumask_weight(second) == 0;
        bpf_cpumask_release(second);
        bpf_cpumask_release(mask);
        check!(empty);
        check!(first);
        check!(swapped);
        check!(cleared && last);
    }
    Ok(())
}

static WHOLE: [u8; 9] = *b"in guest\0";
static PART: [u8; 4] = *b"gue\0";

/// Compare and search texts.
#[syscall]
fn texts() {
    done(1, search());
}

#[inline(always)]
fn search() -> Checked {
    let (whole, part) = (WHOLE.as_ptr().cast(), PART.as_ptr().cast());

    // SAFETY: Both texts end with a zero.
    unsafe {
        check!(bpf_strlen(whole) == 8);
        check!(bpf_strcmp(whole, whole) == 0);
        check!(bpf_strcmp(whole, part) == 1);
        check!(bpf_strchr(whole, b'g'.cast_signed()) == 3);
        check!(bpf_strstr(whole, part) == 3);
        check!(bpf_strstr(part, whole) == -2);
    }
    Ok(())
}

/// Walk over the bits of a number.
#[syscall]
fn bits() {
    done(2, walk());
}

#[inline(always)]
fn walk() -> Checked {
    let words = 0b1010_0001u64;
    let mut state = [0u64; 2];
    let mut sum = 0u64;

    // SAFETY: The iterator is started, used and ended in order. One that
    // failed to start has to be ended too.
    let started = unsafe {
        let started = bpf_iter_bits_new(&raw mut state, &raw const words, 1);
        while let Some(bit) = NonNull::new(bpf_iter_bits_next(&raw mut state)) {
            sum = sum * 10 + u64::from(bit.read_volatile().unsigned_abs());
        }
        bpf_iter_bits_destroy(&raw mut state);
        started
    };
    good!(if started == 0 {
        Ok(())
    } else {
        Err(i64::from(started))
    });
    check!(sum == 57);
    Ok(())
}

/// Look for the first process among all of them.
#[syscall]
fn processes() {
    let mut state = [0u64; 3];
    let mut found = 0u64;
    rcu(|| {
        // SAFETY: The iterator is started, used and ended in order, while
        // no task can be freed.
        unsafe {
            bpf_iter_task_new(&raw mut state, core::ptr::null(), 0);
            while let Some(task) = NonNull::new(bpf_iter_task_next(&raw mut state)) {
                let task = KernelPtr::<u8>::from_address(task.as_ptr() as u64);
                if task.load(field!(task_struct.pid: i32)) == 1 {
                    found += 1;
                }
            }
            bpf_iter_task_destroy(&raw mut state);
        }
    });
    note(3, found);
}

/// Hold the keys that Linux was built with.
#[syscall]
fn keys() {
    // SAFETY: The key is released once, and only if there is one.
    unsafe {
        let key = bpf_lookup_system_key(0);
        if !key.is_null() {
            bpf_key_put(key);
            note(4, 1);
        }
    }
}

/// Stop in the middle.
#[syscall]
fn thrown() {
    note(5, 1);

    // SAFETY: This holds nothing that would have to be released.
    unsafe { bpf_throw(0) };
    note(5, 2);
}
