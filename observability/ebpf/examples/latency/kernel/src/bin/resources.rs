//! Call the kernel's functions for memory, cgroups, sockets, keys and other
//! things that belong to somebody.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use rsl_ebpf::producer::maps::Slot;
use rsl_ebpf::producer::{
    Array, Cgroup, Global, HashMap, KernelPtr, Long, Update, field, global, kernel_enum,
    kernel_has, kernel_type, map, raw, rcu, syscall, task,
};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

type Any = *mut c_void;

unsafe extern "C" {
    fn bpf_copy_from_user_str(to: Any, size: u32, from: *const c_void, flags: u64) -> i32;
    fn bpf_copy_from_user_task_str(
        to: Any,
        size: u32,
        from: *const c_void,
        task: Any,
        flags: u64,
    ) -> i32;
    fn bpf_iter_task_vma_new(state: *mut u64, task: Any, address: u64) -> i32;
    fn bpf_iter_task_vma_next(state: *mut u64) -> Any;
    fn bpf_iter_task_vma_destroy(state: *mut u64);
    fn bpf_rdonly_cast(object: *const c_void, kind: u32) -> Any;
    fn bpf_send_signal_task(task: Any, signal: i32, whole: u32, value: u64) -> i32;

    fn bpf_iter_css_new(state: *mut [u64; 3], start: Any, order: u32) -> i32;
    fn bpf_iter_css_next(state: *mut [u64; 3]) -> Any;
    fn bpf_iter_css_destroy(state: *mut [u64; 3]);
    fn bpf_iter_css_task_new(state: *mut u64, group: Any, flags: u32) -> i32;
    fn bpf_iter_css_task_next(state: *mut u64) -> Any;
    fn bpf_iter_css_task_destroy(state: *mut u64);
    fn bpf_cgroup_read_xattr(group: Any, name: *const c_char, value: *const c_void) -> i32;

    fn bpf_get_root_mem_cgroup() -> Any;
    fn bpf_get_mem_cgroup(group: Any) -> Any;
    fn bpf_put_mem_cgroup(group: Any);
    fn bpf_mem_cgroup_flush_stats(group: Any);
    fn bpf_mem_cgroup_usage(group: Any) -> u64;
    fn bpf_mem_cgroup_vm_events(group: Any, event: u32) -> u64;
    fn bpf_mem_cgroup_memory_events(group: Any, event: u32) -> u64;
    fn bpf_mem_cgroup_page_state(group: Any, item: i32) -> u64;

    fn bpf_get_kmem_cache(address: u64) -> Any;
    fn bpf_iter_kmem_cache_new(state: *mut u64) -> i32;
    fn bpf_iter_kmem_cache_next(state: *mut u64) -> Any;
    fn bpf_iter_kmem_cache_destroy(state: *mut u64);
    fn bpf_iter_dmabuf_new(state: *mut u64) -> i32;
    fn bpf_iter_dmabuf_next(state: *mut u64) -> Any;
    fn bpf_iter_dmabuf_destroy(state: *mut u64);
    fn bpf_strcmp(one: *const c_char, other: *const c_char) -> i32;

    fn bpf_wakeup_sources_read_lock() -> Any;
    fn bpf_wakeup_sources_read_unlock(lock: Any);
    fn bpf_wakeup_sources_get_head() -> Any;

    fn bpf_ksock_create(options: *const [u8; 4], size: u32, error: *mut i32) -> Any;
    fn bpf_ksock_connect(socket: Any, address: *const [u32; 7], size: u32) -> i32;
    fn bpf_ksock_acquire(socket: Any) -> Any;
    fn bpf_ksock_send(socket: Any, data: *const c_void, size: u32) -> i32;
    fn bpf_ksock_release(socket: Any);

    fn bpf_lookup_user_key(serial: i32, flags: u64) -> Any;
    fn bpf_key_put(key: Any);
    fn bpf_verify_pkcs7_signature(data: *const c_void, signature: *const c_void, key: Any) -> i32;

    fn bpf_map_sum_elem_count(map: Any) -> i64;
    fn bpf_dynptr_is_null(view: *const c_void) -> bool;
}

/// The current task as an argument.
#[inline(always)]
fn current() -> Any {
    task::<u8>().address() as Any
}

/// Where the host keeps the text `from the host`.
#[global]
static TEXT: Global<u64> = Global::new(0);

/// Read a text of the host twice.
#[syscall]
fn copies() {
    done(0, copy());
}

#[inline(always)]
fn copy() -> Checked {
    let from = TEXT.get() as *const c_void;
    let mut text = [0u64; 2];
    let to: Any = (&raw mut text).cast();
    let whole = u64::from_ne_bytes(*b"from the");

    // SAFETY: The buffer is as long as the call says.
    unsafe {
        check!(bpf_copy_from_user_str(to, 16, from, 0) == 14);
        check!((&raw const text[0]).read_volatile() == whole);
        text = [0; 2];
        let read = bpf_copy_from_user_task_str(to, 16, from, current(), 1);
        check!(read == 14);
        check!((&raw const text[0]).read_volatile() == whole);
        check!((&raw const text[1]).read_volatile() == u64::from_ne_bytes(*b" host\0\0\0"));
    }
    Ok(())
}

/// Find the part of the host's memory with the text.
#[syscall]
fn areas() {
    done(1, area());
}

#[inline(always)]
fn area() -> Checked {
    let mut state = 0u64;
    let mut found = false;

    // SAFETY: The iterator is started, used and ended in order.
    unsafe {
        bpf_iter_task_vma_new(&raw mut state, current(), 0);
        while let Some(area) = NonNull::new(bpf_iter_task_vma_next(&raw mut state)) {
            let area = KernelPtr::<u8>::from_address(area.as_ptr() as u64);
            let start = area.load(field!(vm_area_struct.vm_start: Long)).get();
            let end = area.load(field!(vm_area_struct.vm_end: Long)).get();
            if (start..end).contains(&TEXT.get()) {
                found = true;
            }
        }
        bpf_iter_task_vma_destroy(&raw mut state);
    }
    check!(found);
    Ok(())
}

/// Read a member through a pointer that is only a number, and signal.
#[syscall]
fn casts() {
    done(2, cast());
}

#[inline(always)]
fn cast() -> Checked {
    // SAFETY: Reads through the result cannot fault. The signal 10 is one
    // that the host waits for, for its whole process.
    unsafe {
        let number = current() as u64;
        let mut task = 0u64;
        check!(raw::probe_read_kernel((&raw mut task).cast(), 8, (&raw const number).cast()) == 0);
        let task = bpf_rdonly_cast(task as *const c_void, kernel_type!(task_struct));
        let task = KernelPtr::<u8>::from_address(task as u64);
        let thread = raw::get_current_pid_tgid() as u32;
        check!(task.load(field!(task_struct.pid: u32)) == thread);
        check!(bpf_send_signal_task(current(), 10, 1, 77) == 0);
    }
    Ok(())
}

/// Read what the host left at its cgroup, and look at the group's tasks and
/// at the groups above and below.
#[syscall]
fn groups() {
    done(3, group());
}

#[map]
static BUFFER: Array<[u32; 4]> = Array::new(1);

#[inline(always)]
fn group() -> Checked {
    // SAFETY: The helper has no arguments.
    let id = unsafe { raw::get_current_cgroup_id() };
    let group = some!(Cgroup::from_id(id));
    let pointer = group.pointer().address() as Any;
    let slot = some!(BUFFER.slot(0));

    // SAFETY: The group stays while `group` lives, and its first member is
    // its own state without a controller. The view is as long as its slot.
    good!(slot.bytes(|view| unsafe {
        match bpf_cgroup_read_xattr(pointer, c"user.rsl".as_ptr(), view.as_ptr()) {
            4 => Ok(()),
            code => Err(code.into()),
        }
    }));
    check!(some!(slot.at(0)).get() == u32::from_ne_bytes(*b"left"));

    let mut state = 0u64;
    let mut found = false;
    let me = current() as u64;

    // SAFETY: The iterator is started, used and ended in order.
    unsafe {
        bpf_iter_css_task_new(&raw mut state, pointer, 0);
        while let Some(task) = NonNull::new(bpf_iter_css_task_next(&raw mut state)) {
            let task = KernelPtr::<u8>::from_address(task.as_ptr() as u64);
            if task.load(field!(task_struct.pid: u32)) == raw::get_current_pid_tgid() as u32 {
                found = true;
            }
        }
        bpf_iter_css_task_destroy(&raw mut state);
    }
    check!(me != 0 && found);

    let above = climb(pointer);
    check!(above == 2);
    Ok(())
}

/// Count a group and those above it, up to three. The verifier follows a
/// number that decides something through every round, so it needs an end.
#[inline(always)]
fn climb(group: Any) -> u64 {
    let up = kernel_enum!(bpf_cgroup_iter_order::BPF_CGROUP_ITER_ANCESTORS_UP);
    let mut state = [0u64; 3];
    let mut count = 0u64;
    rcu(|| {
        // SAFETY: The iterator is started, used and ended in order, while no
        // group can be freed.
        unsafe {
            bpf_iter_css_new(&raw mut state, group, up as u32);
            while !bpf_iter_css_next(&raw mut state).is_null() {
                if count < 3 {
                    count += 1;
                }
            }
            bpf_iter_css_destroy(&raw mut state);
        }
    });
    count
}

/// Read how much memory the host's cgroup uses.
#[syscall]
fn memory() {
    done(4, usage());
}

#[inline(always)]
fn usage() -> Checked {
    // SAFETY: Each reference is released once.
    unsafe {
        let root = some!(NonNull::new(bpf_get_root_mem_cgroup())).as_ptr();
        bpf_put_mem_cgroup(root);
        let group = some!(Cgroup::from_id(raw::get_current_cgroup_id()));
        let memory = bpf_get_mem_cgroup(group.pointer().address() as Any);
        let memory = some!(NonNull::new(memory)).as_ptr();
        bpf_mem_cgroup_flush_stats(memory);
        let used = bpf_mem_cgroup_usage(memory);
        let faults = kernel_enum!(vm_event_item::PGFAULT) as u32;
        let faults = bpf_mem_cgroup_vm_events(memory, faults);
        let low = bpf_mem_cgroup_memory_events(memory, 0);
        let wrong = bpf_mem_cgroup_memory_events(memory, 1000);
        let mapped = kernel_enum!(node_stat_item::NR_ANON_MAPPED) as i32;
        let mapped = bpf_mem_cgroup_page_state(memory, mapped);
        bpf_put_mem_cgroup(memory);

        // The host touches 4 MiB.
        check!(used >= 4 << 20);
        check!(faults > 0 && faults < u64::MAX);
        check!(low == 0 && wrong == u64::MAX);
        check!((4 << 20..u64::MAX).contains(&mapped));
    }
    Ok(())
}

static CACHE: [u8; 12] = *b"task_struct\0";

/// Find the allocator of the current task among all of them.
#[syscall]
fn caches() {
    done(5, cache());
}

#[inline(always)]
fn cache() -> Checked {
    let mut state = 0u64;
    let mut found = false;

    // SAFETY: The iterator is started, used and ended in order. The name is
    // a text of the kernel, read without faults.
    unsafe {
        let own = some!(NonNull::new(bpf_get_kmem_cache(raw::get_current_task()))).as_ptr();
        let own = KernelPtr::<u8>::from_address(own as u64);
        let name = own.load(field!(kmem_cache.name: KernelPtr<u8>));
        check!(bpf_strcmp(name.address() as *const c_char, CACHE.as_ptr().cast()) == 0);

        bpf_iter_kmem_cache_new(&raw mut state);
        while let Some(cache) = NonNull::new(bpf_iter_kmem_cache_next(&raw mut state)) {
            let cache = KernelPtr::<u8>::from_address(cache.as_ptr() as u64);
            let one = cache.load(field!(kmem_cache.name: KernelPtr<u8>));
            if one.address() == name.address() {
                found = true;
            }
        }
        bpf_iter_kmem_cache_destroy(&raw mut state);
    }
    check!(found);
    Ok(())
}

/// Add up the sizes of all buffers that devices share.
#[syscall]
fn shared() {
    let mut state = 0u64;
    let mut size = 0u64;

    // SAFETY: The iterator is started, used and ended in order.
    unsafe {
        bpf_iter_dmabuf_new(&raw mut state);
        while let Some(buffer) = NonNull::new(bpf_iter_dmabuf_next(&raw mut state)) {
            let buffer = KernelPtr::<u8>::from_address(buffer.as_ptr() as u64);
            size += buffer.load(field!(dma_buf.size: Long)).get();
        }
        bpf_iter_dmabuf_destroy(&raw mut state);
    }
    note(6, size);
}

/// Look at what can wake the machine up.
#[syscall]
fn waking() {
    // A kernel for machines that never sleep lacks these.
    let known = kernel_has!(fn bpf_wakeup_sources_read_lock)
        && kernel_has!(fn bpf_wakeup_sources_get_head)
        && kernel_has!(fn bpf_wakeup_sources_read_unlock);
    if !known {
        return note(7, 2);
    }

    // SAFETY: The lock is released once.
    unsafe {
        let lock = bpf_wakeup_sources_read_lock();
        let head = bpf_wakeup_sources_get_head();
        note(7, u64::from(!head.is_null()));
        bpf_wakeup_sources_read_unlock(lock);
    }
}

/// The port of the host's socket.
#[global]
static PORT: Global<u32> = Global::new(0);

/// Send a datagram to the host.
#[syscall]
fn sends() {
    done(8, send());
}

#[inline(always)]
fn send() -> Checked {
    // IPv4, datagrams, UDP.
    let options = [2u8, 2, 17, 0];
    let [family, zero] = 2u16.to_ne_bytes();
    let [.., high, low] = PORT.get().to_be_bytes();
    let address = [
        u32::from_ne_bytes([family, zero, high, low]),
        u32::from_ne_bytes([127, 0, 0, 1]),
        0,
        0,
        0,
        0,
        0,
    ];
    let mut error = 0i32;

    // SAFETY: The sizes are right, and each reference is released once.
    unsafe {
        let socket = bpf_ksock_create(&raw const options, 4, &raw mut error);
        let socket = some!(NonNull::new(socket)).as_ptr();
        let connected = bpf_ksock_connect(socket, &raw const address, 28);
        let second = bpf_ksock_acquire(socket);
        bpf_ksock_release(socket);
        let second = some!(NonNull::new(second)).as_ptr();
        // Linux takes only memory that a program could also write.
        let mut text = u64::from_ne_bytes(*b"kernel\0\0");
        let sent = bpf_ksock_send(second, (&raw mut text).cast(), 6);
        bpf_ksock_release(second);
        good!(if connected == 0 {
            Ok(())
        } else {
            Err(i64::from(connected))
        });
        check!(sent == 6);
    }
    Ok(())
}

/// The keyring that the host trusts, and the bytes of the signature.
#[global]
static RING: Global<u32> = Global::new(0);

#[global]
static SIGNED: Global<u32> = Global::new(0);

/// The signature of the text `signed\n`, which the host fills in.
#[map]
static SIGNATURE: Array<[u8; 1024]> = Array::new(1);

/// Check the signature of a text and of one that is not the same.
#[syscall]
fn trusts() {
    done(9, trust());
}

#[inline(always)]
fn trust() -> Checked {
    let text = some!(BUFFER.slot(0));
    let signature = some!(SIGNATURE.slot(0));
    some!(text.at(0)).set(u32::from_ne_bytes(*b"sign"));
    some!(text.at(1)).set(u32::from_ne_bytes(*b"ed\n\0"));

    // SAFETY: The key is released once.
    unsafe {
        let key = some!(NonNull::new(bpf_lookup_user_key(
            RING.get().cast_signed(),
            0
        )))
        .as_ptr();
        let right = verify(text, signature, 7, key);
        let wrong = verify(text, signature, 6, key);
        bpf_key_put(key);
        good!(right);
        // EKEYREJECTED or EBADMSG.
        check!(matches!(wrong, Err(-129 | -74)));
    }
    Ok(())
}

/// Check the signature of the first bytes of a text.
///
/// # Safety
///
/// `key` must be a key that is held.
#[inline(always)]
unsafe fn verify(
    text: Slot<[u32; 4]>,
    signature: Slot<[u8; 1024]>,
    size: u64,
    key: Any,
) -> Result<(), i64> {
    text.bytes(|text| {
        text.part(0..size, |text| {
            signature.bytes(|all| {
                all.part(0..SIGNED.get().into(), |signature| {
                    // SAFETY: The caller holds the key.
                    let code = unsafe {
                        bpf_verify_pkcs7_signature(text.as_ptr(), signature.as_ptr(), key)
                    };
                    if code == 0 { Ok(()) } else { Err(code.into()) }
                })
            })
        })
    })
}

#[map]
static FEW: HashMap<u32, u32> = HashMap::new(4);

/// Count what a map holds, and ask a view whether it has memory.
#[syscall]
fn counts() {
    done(10, count());
}

#[inline(always)]
fn count() -> Checked {
    for key in 0..3 {
        good!(FEW.update(&key, &1, Update::Any));
    }
    let slot = some!(BUFFER.slot(0));

    // SAFETY: The map is one that Linux counts for, and the view is live.
    unsafe {
        check!(bpf_map_sum_elem_count((&raw const FEW).cast_mut().cast()) == 3);
        check!(slot.bytes(|view| Ok(bpf_dynptr_is_null(view.as_ptr()))) == Ok(false));
    }
    Ok(())
}
