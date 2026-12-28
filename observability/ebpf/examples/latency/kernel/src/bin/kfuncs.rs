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
    fn bpf_cpumask_setall(mask: Mask);
    fn bpf_cpumask_clear(mask: Mask);
    fn bpf_cpumask_full(mask: Mask) -> bool;
    fn bpf_cpumask_copy(to: Mask, from: Mask);
    fn bpf_cpumask_populate(to: Mask, words: *const c_void, size: u64) -> i32;
    fn bpf_cpumask_and(to: Mask, one: Mask, other: Mask) -> bool;
    fn bpf_cpumask_or(to: Mask, one: Mask, other: Mask);
    fn bpf_cpumask_xor(to: Mask, one: Mask, other: Mask);
    fn bpf_cpumask_equal(one: Mask, other: Mask) -> bool;
    fn bpf_cpumask_subset(one: Mask, other: Mask) -> bool;
    fn bpf_cpumask_intersects(one: Mask, other: Mask) -> bool;
    fn bpf_cpumask_first_and(one: Mask, other: Mask) -> u32;
    fn bpf_cpumask_any_distribute(mask: Mask) -> u32;
    fn bpf_cpumask_any_and_distribute(one: Mask, other: Mask) -> u32;

    fn bpf_strcmp(one: *const c_char, other: *const c_char) -> i32;
    fn bpf_strlen(text: *const c_char) -> i32;
    fn bpf_strchr(text: *const c_char, byte: c_char) -> i32;
    fn bpf_strstr(text: *const c_char, part: *const c_char) -> i32;
    fn bpf_strcasecmp(one: *const c_char, other: *const c_char) -> i32;
    fn bpf_strncasecmp(one: *const c_char, other: *const c_char, len: u64) -> i32;
    fn bpf_strcasestr(text: *const c_char, part: *const c_char) -> i32;
    fn bpf_strncasestr(text: *const c_char, part: *const c_char, len: u64) -> i32;
    fn bpf_strnstr(text: *const c_char, part: *const c_char, len: u64) -> i32;
    fn bpf_strchrnul(text: *const c_char, byte: c_char) -> i32;
    fn bpf_strnchr(text: *const c_char, len: u64, byte: c_char) -> i32;
    fn bpf_strrchr(text: *const c_char, byte: i32) -> i32;
    fn bpf_strnlen(text: *const c_char, len: u64) -> i32;
    fn bpf_strspn(text: *const c_char, accept: *const c_char) -> i32;
    fn bpf_strcspn(text: *const c_char, reject: *const c_char) -> i32;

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

/// Combine sets of processors.
#[syscall]
fn sets() {
    done(6, combine());
}

#[inline(always)]
fn combine() -> Checked {
    // SAFETY: Neither mask is null, and each is released once.
    unsafe {
        let one = some!(NonNull::new(bpf_cpumask_create())).as_ptr();
        let Some(other) = NonNull::new(bpf_cpumask_create()) else {
            bpf_cpumask_release(one);
            return Err(line!().into());
        };
        let other = other.as_ptr();
        let result = relations(one, other);
        bpf_cpumask_release(other);
        bpf_cpumask_release(one);
        result
    }
}

/// Check what sets are to each other.
///
/// # Safety
///
/// Both must be masks that are held.
#[inline(always)]
unsafe fn relations(one: Mask, other: Mask) -> Checked {
    // SAFETY: The caller holds the masks.
    unsafe {
        bpf_cpumask_setall(one);
        check!(bpf_cpumask_full(one));
        bpf_cpumask_clear(one);
        check!(bpf_cpumask_empty(one));

        // Processors 0 and 1, and processor 1 alone.
        let words = [0b11u64, 0, 0, 0];
        check!(bpf_cpumask_populate(one, (&raw const words).cast(), 32) == 0);
        bpf_cpumask_copy(other, one);
        check!(bpf_cpumask_equal(one, other));
        bpf_cpumask_clear_cpu(0, other);
        check!(!bpf_cpumask_equal(one, other));
        check!(bpf_cpumask_subset(other, one) && !bpf_cpumask_subset(one, other));
        check!(bpf_cpumask_intersects(one, other));
        check!(bpf_cpumask_first_and(one, other) == 1);
        check!(bpf_cpumask_any_distribute(other) == 1);
        check!(bpf_cpumask_any_and_distribute(one, other) == 1);

        // That leaves 0, then both, then 0 again, and nothing in common.
        bpf_cpumask_xor(one, one, other);
        check!(bpf_cpumask_first(one) == 0 && bpf_cpumask_weight(one) == 1);
        check!(!bpf_cpumask_intersects(one, other));
        bpf_cpumask_or(one, one, other);
        check!(bpf_cpumask_weight(one) == 2);
        check!(bpf_cpumask_and(one, one, other) && bpf_cpumask_equal(one, other));
    }
    Ok(())
}

static WHOLE: [u8; 9] = *b"in guest\0";
static PART: [u8; 4] = *b"gue\0";
static LOUD: [u8; 9] = *b"IN GUEST\0";
static LETTERS: [u8; 4] = *b"ni \0";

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

/// Compare and search parts of texts, and texts in any case.
#[syscall]
fn parts() {
    done(7, compare());
}

#[inline(always)]
fn compare() -> Checked {
    let (whole, part) = (WHOLE.as_ptr().cast(), PART.as_ptr().cast());
    let (loud, letters) = (LOUD.as_ptr().cast(), LETTERS.as_ptr().cast());

    // SAFETY: All texts end with a zero.
    unsafe {
        check!(bpf_strcasecmp(whole, loud) == 0);
        check!(bpf_strcasecmp(whole, part) == 1);
        check!(bpf_strncasecmp(loud, whole, 5) == 0);
        check!(bpf_strcasestr(loud, part) == 3);
        check!(bpf_strncasestr(loud, part, 6) == 3);
        check!(bpf_strncasestr(loud, part, 5) == -2);
        check!(bpf_strnstr(whole, part, 6) == 3);
        check!(bpf_strnstr(whole, part, 5) == -2);
        check!(bpf_strchrnul(whole, b'x'.cast_signed()) == 8);
        check!(bpf_strnchr(whole, 3, b'g'.cast_signed()) == -2);
        check!(bpf_strnchr(whole, 4, b'g'.cast_signed()) == 3);
        check!(bpf_strrchr(whole, b't'.into()) == 7);
        check!(bpf_strnlen(whole, 5) == 5);
        check!(bpf_strspn(whole, letters) == 3);
        check!(bpf_strcspn(whole, part) == 3);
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
