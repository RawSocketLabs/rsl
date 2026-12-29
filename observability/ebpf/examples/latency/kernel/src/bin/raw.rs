//! Call the helper functions that no other guest program calls. Most have no
//! safe function, so this uses `producer::raw`. A program notes zero when all
//! of its checks passed, and otherwise the line of the first one that failed.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::mem::MaybeUninit;

use rsl_ebpf::producer::context::{
    BtfTracePoint, CgroupEgress, CgroupSockOpt, Checksum, Classifier, Context, FEntry, Family,
    Iterator, KProbe, PerfEvent, Route, RouteTransmit, StructOps, Syscall, TcxEgress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    Array, CgroupStorage, Global, InodeStorage, KernelPtr, Long, PerfCounters, PerfEvents,
    SocketStorage, cgroup_egress, cgroup_setsockopt, fentry, field, global, iter, kernel_has,
    kprobe, lsm, lwt_seg6local, lwt_xmit, map, perf_event, pid_tgid, raw, struct_ops, syscall,
    task, tc, tcx_egress, tp_btf, xdp,
};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

/// This CPU, as an index for a perf event map.
const THIS_CPU: u64 = 0xffff_ffff;

const EINVAL: i64 = -22;
const ENOENT: i64 = -2;

/// A kernel object as an argument for a helper.
#[inline(always)]
fn object(pointer: KernelPtr<u8>) -> *mut c_void {
    pointer.address() as *mut c_void
}

/// The context as an argument for a helper.
#[inline(always)]
fn context<Kind: Family>(ctx: &Context<Kind>) -> *mut c_void {
    ctx.as_ptr().cast_mut().cast()
}

/// Did the kernel's stack have four functions? On loongarch64, Linux does not
/// see past the program.
#[inline(always)]
fn whole_stack(size: i64) -> bool {
    size == 32 || kernel_has!(pt_regs.csr_era) && size >= 8
}

/// Can the kernel's code be at this address? Its addresses have the highest
/// bit set, except on s390x, where they are no higher than others.
#[inline(always)]
fn kernel_code(address: u64) -> bool {
    address >> 63 == 1 || kernel_has!(pt_regs.last_break) && address != 0
}

/// Turn the result of a helper that returns zero or a negative error.
#[inline(always)]
fn status(code: i64) -> Result<(), i64> {
    if code == 0 { Ok(()) } else { Err(code) }
}

/// The address of a value as an argument for a helper.
#[inline(always)]
fn output<T>(value: &mut T) -> *mut c_void {
    (&raw mut *value).cast()
}

/// What a program with a test run gets from the host.
#[syscall]
fn thread(ctx: Context<Syscall>) {
    done(0, current(&ctx));
}

/// Bytes that `snprintf` formats and `probe_read_str` reads.
static WORD: [u8; 4] = *b"rsl\0";
static LINE: [u8; 13] = *b"rsl raw %llu\0";
static TERMINATED: [u8; 9] = *b"%s is %d\0";

#[inline(always)]
fn current(ctx: &Context<Syscall>) -> Checked {
    let [text, device, inode, ..] = ctx.input::<[u64; 6]>();
    let current = task::<u8>();

    // SAFETY: Each helper writes at most the size of the buffer that it gets,
    // and reads only terminated text or live kernel memory.
    unsafe {
        // Linux returns this address as a signed `long`.
        let mut address = raw::get_current_task();
        if kernel_has!(pt_regs.uregs) {
            address &= 0xffff_ffff;
        }
        check!(address == current.address());
        check!(raw::get_numa_node_id() == 0);

        let mut pid = 0i32;
        let member = current.at(field!(task_struct.tgid: i32)).address();
        let member = member as *const c_void;

        // On s390x, an address alone does not tell whose memory it means.
        let s390x = kernel_has!(pt_regs.last_break);
        good!(status(if s390x {
            raw::probe_read_kernel(output(&mut pid), 4, member)
        } else {
            raw::probe_read(output(&mut pid), 4, member)
        }));
        check!(pid == 1);

        let mut word = [0u8; 8];
        let text_of_kernel = WORD.as_ptr().cast();
        let length = if s390x {
            raw::probe_read_kernel_str(output(&mut word), 8, text_of_kernel)
        } else {
            raw::probe_read_str(output(&mut word), 8, text_of_kernel)
        };
        check!(length == 4 && word == *b"rsl\0\0\0\0\0");

        let printed = raw::trace_printk(LINE.as_ptr().cast(), 13, 77, 0, 0);
        check!(printed > 0);

        // The process has the same IDs in its own namespace.
        let mut ids = [0u32; 2];
        good!(status(raw::get_ns_current_pid_tgid(
            device,
            inode,
            output(&mut ids),
            8
        )));
        check!(u64::from(ids[0]) == pid_tgid() & 0xffff_ffff);
        check!(ids[1] == 1);
        check!(raw::get_ns_current_pid_tgid(device, inode + 1, output(&mut ids), 8) == EINVAL);

        let mut line = [0u8; 16];
        let mut values = [WORD.as_ptr() as u64, 7];
        let length = raw::snprintf(
            line.as_mut_ptr().cast(),
            16,
            TERMINATED.as_ptr().cast(),
            values.as_mut_ptr(),
            16,
        );
        check!(length == 9 && line == *b"rsl is 7\0\0\0\0\0\0\0\0");

        let mut word = [0u8; 8];
        good!(status(raw::copy_from_user_task(
            output(&mut word),
            8,
            text as *const c_void,
            object(current),
            0
        )));
        check!(word == *b"in guest");
    }
    Ok(())
}

/// Look at the registers, the stack and the memory of the calling thread.
#[syscall]
fn registers() {
    done(1, caller());
}

/// The memory area that `find_vma` found.
#[repr(C)]
struct Area {
    start: u64,
    end: u64,
}

/// Linux calls this with the area that holds the address.
extern "C" fn area(_task: *mut c_void, area: *mut c_void, found: *mut Area) -> u64 {
    let area = KernelPtr::<u8>::from_address(area as u64);
    let start = area.load(field!(vm_area_struct.vm_start: Long)).get();
    let end = area.load(field!(vm_area_struct.vm_end: Long)).get();

    // SAFETY: `find_vma` passes the address of the caller's live value on.
    unsafe { found.write(Area { start, end }) };
    0
}

#[inline(always)]
fn caller() -> Checked {
    /// Look at the stack of the process instead of the kernel's.
    const USER_STACK: u64 = 1 << 8;
    let current = object(task());

    // SAFETY: The task is the running one, and each helper writes at most the
    // size of the buffer that it gets.
    unsafe {
        let registers = raw::task_pt_regs(current).cast_unsigned();
        let registers = KernelPtr::<u8>::from_address(registers);

        // The number of the system call `bpf` depends on the processor.
        let x86_64 = kernel_has!(pt_regs.orig_ax) && kernel_has!(pt_regs.ip);
        let arm64 = kernel_has!(pt_regs.syscallno) && kernel_has!(pt_regs.pc);
        let s390x = kernel_has!(pt_regs.int_code) && kernel_has!(pt_regs.psw.addr);
        let riscv64 = kernel_has!(pt_regs.a7) && kernel_has!(pt_regs.epc);
        let powerpc64 = kernel_has!(pt_regs.user_regs.softe)
            && kernel_has!(pt_regs.user_regs.gpr)
            && kernel_has!(pt_regs.user_regs.nip);
        let loongarch64 = kernel_has!(pt_regs.csr_era) && kernel_has!(pt_regs.regs);
        let powerpc = kernel_has!(pt_regs.user_regs.mq)
            && kernel_has!(pt_regs.user_regs.gpr)
            && kernel_has!(pt_regs.user_regs.nip);
        let mips64 = kernel_has!(pt_regs.cp0_epc) && kernel_has!(pt_regs.regs);
        let arm = kernel_has!(pt_regs.uregs);
        let known = x86_64 || arm64 || s390x || riscv64 || powerpc64 || loongarch64;
        check!(known || powerpc || mips64 || arm);
        let address = if x86_64 {
            check!(good!(registers.get(field!(pt_regs.orig_ax: u64))) == 321);
            good!(registers.get(field!(pt_regs.ip: u64)))
        } else if s390x {
            // The high half has the length of the instruction.
            let code = good!(registers.get(field!(pt_regs.int_code: u32)));
            check!(code & 0xffff == 351);
            good!(registers.get(field!(pt_regs.psw.addr: u64)))
        } else if riscv64 {
            check!(good!(registers.get(field!(pt_regs.a7: u64))) == 280);
            good!(registers.get(field!(pt_regs.epc: u64)))
        } else if powerpc64 {
            check!(good!(registers.get(field!(pt_regs.user_regs.gpr[0]: Long))).get() == 361);
            good!(registers.get(field!(pt_regs.user_regs.nip: Long))).get()
        } else if loongarch64 {
            check!(good!(registers.get(field!(pt_regs.regs[11]: u64))) == 280);
            good!(registers.get(field!(pt_regs.csr_era: u64)))
        } else if powerpc {
            check!(good!(registers.get(field!(pt_regs.user_regs.gpr[0]: Long))).get() == 361);
            good!(registers.get(field!(pt_regs.user_regs.nip: Long))).get()
        } else if mips64 {
            check!(good!(registers.get(field!(pt_regs.regs[2]: u64))) == 5315);
            good!(registers.get(field!(pt_regs.cp0_epc: u64)))
        } else if arm {
            check!(good!(registers.get(field!(pt_regs.uregs[7]: Long))).get() == 386);
            good!(registers.get(field!(pt_regs.uregs[15]: Long))).get()
        } else {
            check!(good!(registers.get(field!(pt_regs.syscallno: i32))) == 280);
            good!(registers.get(field!(pt_regs.pc: u64)))
        };

        let mut found = Area { start: 0, end: 0 };
        let step = area as extern "C" fn(*mut c_void, *mut c_void, *mut Area) -> u64;
        good!(status(raw::find_vma(
            current,
            address,
            step as *mut c_void,
            output(&mut found),
            0
        )));
        check!(found.start <= address && address < found.end);

        let mut stack = [0u64; 4];
        let size = raw::get_task_stack(current, output(&mut stack), 32, 0);

        check!(whole_stack(size) && kernel_code(stack[0]));
        let size = raw::get_task_stack(current, output(&mut stack), 32, USER_STACK);
        check!(size >= 8 && stack[0] == address);

        // This processor may have no record of branches, but it knows flags.
        let mut branches = [0u64; 6];
        check!(raw::get_branch_snapshot(output(&mut branches), 48, 1) == EINVAL);
        let size = raw::get_branch_snapshot(output(&mut branches), 48, 0);
        check!(size == ENOENT || size == 24 || size == 48);
    }
    Ok(())
}

/// Find a type and a function of the kernel by name, and make a map.
#[syscall]
fn system(ctx: Context<Syscall>) {
    done(2, lookup(&ctx));
}

static STRUCTURE: [u8; 10] = *b"list_head\0";
static FUNCTION: [u8; 18] = *b"bpf_fentry_test1\0\0";

#[inline(always)]
fn lookup(ctx: &Context<Syscall>) -> Checked {
    const STRUCT: u32 = 4;
    const MAP_CREATE: u32 = 0;
    const ARRAY: u32 = 2;
    const EBADF: i64 = -9;
    let [_, _, _, kind, address, _] = ctx.input::<[u64; 6]>();

    // SAFETY: The names are terminated, and all sizes are those of the values.
    unsafe {
        let name = STRUCTURE.as_ptr().cast_mut().cast();
        check!(raw::btf_find_by_name_kind(name, 10, STRUCT, 0).cast_unsigned() == kind);

        let mut found = 0u64;
        let name = FUNCTION.as_ptr().cast::<c_char>();
        good!(status(raw::kallsyms_lookup_name(
            name,
            17,
            0,
            &raw mut found
        )));
        check!(found == address);

        // The type, two sizes, the number of entries and flags.
        let mut create = [ARRAY, 4, 8, 3, 0];
        let descriptor = raw::sys_bpf(MAP_CREATE, output(&mut create), 20);
        check!(descriptor > 2);
        let descriptor = descriptor as u32;
        good!(status(raw::sys_close(descriptor)));
        check!(raw::sys_close(descriptor) == EBADF);
    }
    Ok(())
}

/// Describes a value that Linux prints with the names of its members.
#[repr(C)]
struct Typed {
    value: *mut c_void,
    kind: u32,
    flags: u32,
}

/// Print the links between tasks.
#[iter(task)]
fn tasks(ctx: Context<Iterator>, task: KernelPtr<u8>) {
    if task.address() == 0 || task.load(field!(task_struct.pid: i32)) != 1 {
        return;
    }
    let mut typed = Typed {
        value: task
            .at(field!(task_struct.tasks.next: KernelPtr<u8>))
            .address() as *mut c_void,
        kind: LIST.get(),
        flags: 0,
    };
    done(3, print(&ctx, &mut typed));
}

/// Type ID of the kernel's `list_head`.
#[global]
static LIST: Global<u32> = Global::new(0);

#[allow(clippy::cast_ptr_alignment)]
#[inline(always)]
fn print(ctx: &Context<Iterator>, typed: &mut Typed) -> Checked {
    // SAFETY: The context starts with the address of a live
    // struct bpf_iter_meta, which starts with the address of the file.
    let file = unsafe {
        let meta = ctx.as_ptr().cast::<*const *mut c_void>().read_volatile();
        if kernel_has!(pt_regs.uregs) {
            meta.cast::<u32>().read_volatile() as usize as *mut c_void
        } else {
            meta.read_volatile()
        }
    };
    let mut text = [0u8; 24];

    let size = if kernel_has!(pt_regs.uregs) { 12 } else { 16 };
    if kernel_has!(pt_regs.uregs) {
        // The first member has only 32 bits there. The others move down, over
        // the upper half of the address, which the verifier lets nobody split.
        let words = (&raw mut *typed).cast::<u32>();

        // SAFETY: Both places are inside the structure.
        unsafe {
            words.add(1).write_volatile(LIST.get());
            words.add(2).write_volatile(0);
        }
    }
    let typed = output(typed);

    // SAFETY: The value has the type with this ID, and the sizes are right.
    unsafe {
        good!(status(raw::seq_printf_btf(file, typed, size, 0)));
        let length = raw::snprintf_btf(text.as_mut_ptr().cast(), 24, typed, size, 0);
        check!(length > 24);
    }

    // Comparing this many bytes with a constant is a call of a function.
    check!(text[..19] == *b"(struct list_head){");
    Ok(())
}

#[map]
static CLOCKS: PerfCounters = PerfCounters::new();

#[map]
static EVENTS: PerfEvents<u64> = PerfEvents::new();

/// The address of a map as an argument for a helper.
macro_rules! address {
    ($map:ident) => {
        (&raw const $map).cast_mut().cast::<c_void>()
    };
}

/// Read a counter and the own stack.
#[fentry(bpf_fentry_test1)]
fn counter(ctx: Context<FEntry>) {
    done(4, count(&ctx));
}

#[inline(always)]
fn count(ctx: &Context<FEntry>) -> Checked {
    let mut stack = [0u64; 4];

    // SAFETY: The helpers get a live map, the context and the buffer's size.
    unsafe {
        check!(raw::perf_event_read(address!(CLOCKS), THIS_CPU).cast_signed() > 0);
        let size = raw::get_stack(context(ctx), output(&mut stack), 32, 0);
        check!(whole_stack(size) && kernel_code(stack[0]));
    }
    Ok(())
}

/// Like `done` for a program that runs many times. The host finds a failure
/// in a second slot, where a later success does not replace it.
fn each(slot: u32, checked: Checked) {
    if let Err(failure) = checked {
        note(slot + 32, failure);
    }
    done(slot, checked);
}

/// A sample without the processor's record of branches.
#[perf_event]
fn sample(ctx: Context<PerfEvent>) {
    each(5, branches(&ctx));
}

#[inline(always)]
fn branches(ctx: &Context<PerfEvent>) -> Checked {
    let mut records = [0u64; 6];

    // SAFETY: The helper gets the context and the buffer's size.
    unsafe {
        let unknown = raw::read_branch_records(context(ctx), output(&mut records), 48, 2);
        check!(unknown == EINVAL);
        let size = raw::read_branch_records(context(ctx), output(&mut records), 48, 0);
        check!(size == ENOENT);
    }
    Ok(())
}

/// Send an event with the start of a packet from outside of its program.
#[fentry(eth_type_trans)]
fn received(_ctx: Context<FEntry>, packet: KernelPtr<u8>) {
    let mut event = 6u64;

    // SAFETY: The helper gets a live packet and map, and the size of the
    // event.
    let sent = unsafe {
        raw::skb_output(
            object(packet),
            address!(EVENTS),
            THIS_CPU | 14 << 32,
            output(&mut event).cast(),
            8,
        )
    };
    done(6, status(sent).map_err(|_| line!().into()));
}

#[xdp]
fn passed(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(7, ctx.packet_len());
    ctx.pass()
}

/// The same for the packet of another program.
#[fentry]
fn watched(_ctx: Context<FEntry>, packet: KernelPtr<u8>) {
    let mut event = 8u64;

    // SAFETY: As above, with a packet of an XDP program.
    let sent = unsafe {
        raw::xdp_output(
            object(packet),
            address!(EVENTS),
            THIS_CPU | 20 << 32,
            output(&mut event).cast(),
            8,
        )
    };
    done(8, status(sent).map_err(|_| line!().into()));
}

/// Ports of the sockets that the host opened.
const LISTENER4: u16 = 6001;
const LISTENER6: u16 = 6002;
const DEFERRED: u16 = 6004;
const CLOSED: u16 = 6005;
const DATAGRAM6: u16 = 6006;

/// Take each kind of TCP socket for what it is.
#[iter(tcp)]
fn streams(_ctx: Context<Iterator>, socket: KernelPtr<u8>) {
    if socket.address() == 0 {
        return;
    }
    let local = socket.load(field!(sock_common.skc_num: u16));
    let remote = u16::from_be(socket.load(field!(sock_common.skc_dport: u16)));
    let state = socket.load(field!(sock_common.skc_state: u8));
    match (local, remote) {
        (LISTENER4, _) => done(9, listener(object(socket), false)),
        (LISTENER6, _) => done(10, listener(object(socket), true)),
        (DEFERRED, 1..) if state == 12 => done(12, request(object(socket))),
        (_, CLOSED) if state == 6 => done(13, waiting(object(socket))),
        _ => {}
    }
}

#[inline(always)]
fn listener(socket: *mut c_void, six: bool) -> Checked {
    // SAFETY: The iterator holds the socket. The verifier knows its type.
    unsafe {
        let stream = raw::skc_to_tcp_sock(socket);
        check!(!stream.is_null());
        let stream = KernelPtr::<u8>::from_address(stream as u64);
        check!(stream.load(field!(tcp_sock.rcv_nxt: u32)) == 0);
        check!(raw::skc_to_tcp6_sock(socket).is_null() != six);
        check!(raw::skc_to_tcp_request_sock(socket).is_null());
        check!(raw::skc_to_tcp_timewait_sock(socket).is_null());
    }
    Ok(())
}

#[inline(always)]
fn request(socket: *mut c_void) -> Checked {
    // SAFETY: As above.
    unsafe {
        check!(!raw::skc_to_tcp_request_sock(socket).is_null());
        check!(raw::skc_to_tcp_sock(socket).is_null());
    }
    Ok(())
}

#[inline(always)]
fn waiting(socket: *mut c_void) -> Checked {
    // SAFETY: As above.
    unsafe {
        check!(!raw::skc_to_tcp_timewait_sock(socket).is_null());
        check!(raw::skc_to_tcp_sock(socket).is_null());
    }
    Ok(())
}

#[iter(udp)]
fn datagrams(_ctx: Context<Iterator>, socket: KernelPtr<u8>) {
    if socket.address() == 0 || socket.load(field!(sock_common.skc_num: u16)) != DATAGRAM6 {
        return;
    }

    // SAFETY: As above.
    let six = unsafe { raw::skc_to_udp6_sock(object(socket)) };
    note(14, u64::from(!six.is_null()));
}

#[iter(unix)]
fn locals(_ctx: Context<Iterator>, socket: KernelPtr<u8>) {
    if socket.address() != 0 {
        // SAFETY: As above.
        let local = unsafe { raw::skc_to_unix_sock(object(socket)) };
        note(15, u64::from(!local.is_null()));
    }
}

/// Look at the socket behind each open file of the first process.
#[iter(task_file)]
fn files(_ctx: Context<Iterator>, task: KernelPtr<u8>, _number: u32, file: KernelPtr<u8>) {
    if task.address() == 0 || file.address() == 0 {
        return;
    }

    // SAFETY: The iterator holds the file. The verifier knows its type.
    let socket = unsafe { raw::sock_from_file(object(file)) };
    if !socket.is_null() {
        let kind = KernelPtr::<u8>::from_address(socket as u64).load(field!(socket.type: i16));
        note(16, u64::from(kind.unsigned_abs()));
    }
}

/// Give a packet a tunnel to go through, and read it back.
#[tc]
fn tunnel(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(17, encapsulate(&ctx));
    ctx.pass()
}

#[inline(always)]
fn encapsulate(ctx: &Context<Classifier>) -> Checked {
    // struct bpf_tunnel_key: ID, remote address, type of service with the
    // time to live, label, local address.
    let mut key = [0u32; 11];
    let nine = u32::from_ne_bytes([0, 9, 0, 0]);
    let mut options = [0u8; 8];
    let packet = context(ctx);

    // SAFETY: All sizes are those of the values.
    unsafe {
        check!(raw::skb_get_tunnel_key(packet, output(&mut key), 44, 0) == EINVAL);
        key = [5, 0x0a01_0001, 0, 0, 0, nine, 0, 0x0a01_0002, 0, 0, 0];
        good!(status(raw::skb_set_tunnel_key(
            packet,
            output(&mut key),
            44,
            0
        )));
        let mut given = *b"rsl data";
        good!(status(raw::skb_set_tunnel_opt(
            packet,
            output(&mut given),
            8
        )));

        // Linux reads it as the other end does, which swaps the addresses.
        key = [0; 11];
        good!(status(raw::skb_get_tunnel_key(
            packet,
            output(&mut key),
            44,
            0
        )));
        check!(key[0] == 5 && key[5].to_ne_bytes()[1] == 9);
        check!(key[1] == 0x0a01_0002 && key[7] == 0x0a01_0001);
        check!(raw::skb_get_tunnel_opt(packet, output(&mut options), 8) == 8);
        check!(options == given);

        // No IPsec protected this packet. This is struct bpf_xfrm_state.
        let mut state = [0u32; 7];
        check!(raw::skb_get_xfrm_state(packet, 0, output(&mut state), 28, 0) == EINVAL);
    }
    Ok(())
}

/// Change a packet whose sum a network card computed, and then the sum.
/// Linux checks it after the program.
#[tc]
fn summed(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(18, adjust(&ctx));
    ctx.pass()
}

#[inline(always)]
fn adjust(ctx: &Context<Classifier>) -> Checked {
    let mut old = good!(ctx.load::<[u8; 4]>(44));
    let mut new = *b"\x12\x34\x56\x79";
    good!(ctx.store(44, &new, Checksum::Keep));

    // SAFETY: Both sizes are those of the values.
    unsafe {
        let change = raw::csum_diff(output(&mut old).cast(), 4, output(&mut new).cast(), 4, 0);
        check!(change >= 0);
        check!(raw::csum_update(context(ctx), change as u32) >= 0);
    }
    Ok(())
}

/// Say how many checksums of a packet are known to be right.
#[tc]
fn trusted(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(19, levels(&ctx));
    ctx.pass()
}

#[inline(always)]
fn levels(ctx: &Context<Classifier>) -> Checked {
    const QUERY: u64 = 0;
    const MORE: u64 = 1;
    const LESS: u64 = 2;
    const NONE: u64 = 3;
    const EACCES: i64 = -13;
    let packet = context(ctx);

    // SAFETY: The helper gets the context and a number.
    unsafe {
        check!(raw::csum_level(packet, QUERY) == EACCES);
        good!(status(raw::csum_level(packet, MORE)));
        check!(raw::csum_level(packet, QUERY) == 0);
        good!(status(raw::csum_level(packet, MORE)));
        check!(raw::csum_level(packet, QUERY) == 1);
        good!(status(raw::csum_level(packet, LESS)));
        check!(raw::csum_level(packet, QUERY) == 0);
        good!(status(raw::csum_level(packet, NONE)));
        check!(raw::csum_level(packet, QUERY) == EACCES);
    }
    Ok(())
}

/// Answer the start of a connection without memory of it, and recognize the
/// other end's next segment.
#[tc]
fn cookies(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(20, handshake(&ctx));
    ctx.pass()
}

/// A TCP header without options, from port 9 to the first listener.
#[inline(always)]
fn segment(sequence: u32, acknowledged: u32, flags: u8) -> [u32; 5] {
    [
        u32::from_ne_bytes([0, 9, 0x17, 0x71]),
        sequence.to_be(),
        acknowledged.to_be(),
        u32::from_ne_bytes([5 << 4, flags, 0xff, 0xff]),
        0,
    ]
}

#[inline(always)]
fn handshake(ctx: &Context<Classifier>) -> Checked {
    const SYN: u8 = 2;
    const ACK: u8 = 16;
    const THIS_NETWORK: u64 = u64::MAX;
    let local = u32::from_ne_bytes([127, 0, 0, 1]);

    // IPv4 and IPv6 headers from and to this host, and the addresses and
    // ports of the connection.
    let mut four = [u32::from_ne_bytes([0x45, 0, 0, 40]), 0, 0, local, local];
    let last = 1u32.to_be();
    let mut six = [
        u32::from_ne_bytes([0x60, 0, 0, 0]),
        0,
        0,
        0,
        0,
        last,
        0,
        0,
        0,
        last,
    ];
    let mut tuple = [local, local, u32::from_ne_bytes([0, 9, 0x17, 0x71])];
    let mut first = segment(1000, 0, SYN);

    // SAFETY: All sizes are those of the values. The socket is released once
    // on every way out.
    unsafe {
        let cookie = raw::tcp_raw_gen_syncookie_ipv4(output(&mut four), output(&mut first), 20);
        check!(cookie >> 32 > 0);
        let mut second = segment(1001, (cookie as u32).wrapping_add(1), ACK);
        let known = raw::tcp_raw_check_syncookie_ipv4(output(&mut four), output(&mut second));
        good!(status(known));
        let mut wrong = segment(1001, cookie as u32, ACK);
        let known = raw::tcp_raw_check_syncookie_ipv4(output(&mut four), output(&mut wrong));
        check!(known < 0);

        let cookie = raw::tcp_raw_gen_syncookie_ipv6(output(&mut six), output(&mut first), 20);
        check!(cookie >> 32 > 0);
        let mut second = segment(1001, (cookie as u32).wrapping_add(1), ACK);
        let known = raw::tcp_raw_check_syncookie_ipv6(output(&mut six), output(&mut second));
        good!(status(known));

        // The same with the settings of a listening socket.
        let packet = context(ctx);
        let listener = raw::skc_lookup_tcp(packet, output(&mut tuple), 12, THIS_NETWORK, 0);
        check!(!listener.is_null());
        let cookie =
            raw::tcp_gen_syncookie(listener, output(&mut four), 20, output(&mut first), 20);
        let mut second = segment(1001, (cookie as u32).wrapping_add(1), ACK);
        let known =
            raw::tcp_check_syncookie(listener, output(&mut four), 20, output(&mut second), 20);
        raw::sk_release(listener);
        check!(cookie >> 32 > 0);
        good!(status(known));
    }
    Ok(())
}

/// ID of the topmost cgroup. The host sends from a cgroup in it.
#[global]
static ROOT: Global<u64> = Global::new(0);

/// See the classes that a datagram for port 5012 belongs to.
#[tcx_egress]
fn leaving(ctx: Context<TcxEgress>) -> Verdict<TcxEgress> {
    if ctx.load(36) == Ok(5012u16.to_be_bytes()) {
        done(21, classes(&ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn classes(ctx: &Context<TcxEgress>) -> Checked {
    const CLASS: u32 = 0x1_0002;
    const REALM: u32 = 7;
    let packet = context(ctx);

    // SAFETY: The helpers get the context and a number.
    unsafe {
        check!(raw::get_cgroup_classid(packet) == CLASS);
        check!(raw::skb_cgroup_classid(packet) == u64::from(CLASS));
        check!(raw::get_route_realm(packet) == REALM);
        check!(raw::skb_ancestor_cgroup_id(packet, 0) == ROOT.get());
        check!(raw::skb_ancestor_cgroup_id(packet, 1) == ctx.cgroup_id());
        check!(raw::skb_ancestor_cgroup_id(packet, 9) == 0);
    }
    check!(ctx.cgroup_id() != ROOT.get());
    Ok(())
}

#[map]
static SOCKETS: SocketStorage<u64> = SocketStorage::new();

/// Look at the socket behind a datagram for port 5013, and forget a value of it.
#[cgroup_egress]
fn owner(ctx: Context<CgroupEgress>) -> Verdict<CgroupEgress> {
    if ctx.load(9) == Ok(17u8) && ctx.load(22) == Ok(5013u16.to_be_bytes()) {
        done(22, belongs(&ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn belongs(ctx: &Context<CgroupEgress>) -> Checked {
    let socket = some!(ctx.socket());
    let full = some!(socket.full());

    let pointer = full.as_ptr().cast_mut().cast();

    // SAFETY: The socket is live and the verifier knows its type.
    unsafe {
        check!(raw::sk_ancestor_cgroup_id(pointer, 0) == ROOT.get());
        check!(raw::sk_ancestor_cgroup_id(pointer, 1) == full.cgroup_id());
    }
    check!(full.cgroup_id() != ROOT.get());
    check!(SOCKETS.delete(&full) == Err(ENOENT));
    check!(some!(SOCKETS.slot_or(&full, &3)).get() == 3);
    good!(SOCKETS.delete(&full));
    check!(SOCKETS.slot(&full).is_none());
    Ok(())
}

/// See which packets for port 6003 belong to a connection with many paths.
#[cgroup_egress]
fn multipath(ctx: Context<CgroupEgress>) -> Verdict<CgroupEgress> {
    let socket = ctx.socket();
    if let Some(full) = socket.as_ref().and_then(|socket| socket.full())
        && ctx.load(22) == Ok(6003u16.to_be_bytes())
    {
        // SAFETY: The socket is live and the verifier knows its type.
        let multipath = unsafe { raw::skc_to_mptcp_sock(full.as_ptr().cast_mut().cast()) };
        note(11, u64::from(!multipath.is_null()));
    }
    ctx.pass()
}

/// See the error that the call would return.
#[cgroup_setsockopt]
fn option(ctx: Context<CgroupSockOpt>) -> Verdict<CgroupSockOpt> {
    done(23, answer());
    ctx.allow()
}

#[inline(always)]
fn answer() -> Checked {
    // SAFETY: The helpers take only numbers.
    unsafe {
        check!(raw::get_retval() == 0);
        check!(raw::set_retval(-111) == 0);
        check!(raw::get_retval() == -111);
        check!(raw::set_retval(0) == 0);
    }
    Ok(())
}

#[map]
static GROUPS: CgroupStorage<u64> = CgroupStorage::new();

/// Forget a value of a new cgroup.
#[tp_btf(cgroup_mkdir)]
fn group(_ctx: Context<BtfTracePoint>, group: KernelPtr<u8>) {
    done(24, forget(group));
}

#[inline(always)]
fn forget(group: KernelPtr<u8>) -> Checked {
    check!(GROUPS.slot_or(group, &3).is_some());
    good!(GROUPS.delete(group));
    check!(GROUPS.slot(group).is_none());
    check!(GROUPS.delete(group) == Err(ENOENT));
    Ok(())
}

#[map]
static FILES: InodeStorage<u64> = InodeStorage::new();

/// Whether Linux measures files, which needs `CONFIG_IMA`.
#[global]
static MEASURED: Global<u32> = Global::new(0);

/// Look at a program before it starts, and mark it as privileged.
#[lsm(bprm_creds_for_exec, sleepable)]
fn execute(start: KernelPtr<u8>, previous: i32) -> i32 {
    done(25, inspect(start));
    previous
}

#[inline(always)]
fn inspect(start: KernelPtr<u8>) -> Checked {
    /// Tell the program to distrust its environment.
    const SECURE: u64 = 1;
    const SHA256: i64 = 4;
    const UNSUPPORTED: i64 = -95;
    let file = start.load(field!(linux_binprm.file: KernelPtr<u8>));
    let inode = file.load(field!(file.f_inode: KernelPtr<u8>));
    let path = file.at(field!(file.f_path.mnt: KernelPtr<u8>)).address() as *const c_void;
    let mut name = [0u8; 16];
    let (mut whole, mut known) = ([0u64; 4], [0u64; 4]);

    // SAFETY: The hook holds the file, and all sizes are those of the values.
    unsafe {
        let length = raw::d_path(path, name.as_mut_ptr().cast(), 16);
        check!(length == 6 && name[..6] == *b"/init\0");
        let file = raw::ima_file_hash(object(file), output(&mut whole), 32);
        let inode = raw::ima_inode_hash(object(inode), output(&mut known), 32);
        if MEASURED.get() == 1 {
            check!(file == SHA256 && inode == SHA256);
            check!(whole == known && whole[0] != 0);
        } else {
            check!(file == UNSUPPORTED && inode == UNSUPPORTED);
        }
        good!(status(raw::bprm_opts_set(object(start), SECURE)));
    }
    check!(some!(FILES.slot_or(inode, &5)).get() == 5);
    good!(FILES.delete(inode));
    check!(FILES.slot(inode).is_none());
    Ok(())
}

/// Put an outer header in front of a packet on its route.
#[lwt_xmit]
fn wrap(ctx: Context<RouteTransmit>) -> Verdict<RouteTransmit> {
    done(26, enclose(&ctx));
    ctx.drop()
}

#[inline(always)]
fn enclose(ctx: &Context<RouteTransmit>) -> Checked {
    /// `BPF_LWT_ENCAP_IP`.
    const IP: u32 = 2;
    let length = ctx.packet_len();
    let mut header = [
        u32::from_ne_bytes([0x45, 0, 0, 52]),
        0,
        u32::from_ne_bytes([64, 4, 0, 0]),
        u32::from_ne_bytes([10, 5, 0, 1]),
        u32::from_ne_bytes([10, 5, 0, 2]),
    ];

    // SAFETY: The size is that of the header.
    let pushed = unsafe { raw::lwt_push_encap(context(ctx), IP, output(&mut header), 20) };
    good!(status(pushed));
    check!(ctx.packet_len() == length + 20);
    check!(good!(ctx.load::<[u8; 4]>(12)) == [10, 5, 0, 1]);
    check!(good!(ctx.load::<u8>(20)) == 0x45);
    Ok(())
}

/// Extend the header of a packet that visits a list of segments, and look up
/// its next one.
#[lwt_seg6local]
fn visit(ctx: Context<Route>) -> Verdict<Route> {
    done(27, extend(&ctx));
    ctx.drop()
}

#[inline(always)]
fn extend(ctx: &Context<Route>) -> Checked {
    /// The tag in the routing header behind an IPv6 header.
    const TAG: u32 = 40 + 6;

    /// The end of this header with two segments.
    const END: u32 = 40 + 8 + 32;

    /// `SEG6_LOCAL_ACTION_END_T`, which looks into one routing table.
    const LOOK_UP: u32 = 3;
    let packet = context(ctx);
    let tag = [7u8, 8];

    // Eight bytes of padding as an option.
    let padding = [4u8, 6, 0, 0, 0, 0, 0, 0];
    let mut table = 254u32;

    // SAFETY: All sizes are those of the values.
    unsafe {
        good!(status(raw::lwt_seg6_store_bytes(
            packet,
            TAG,
            tag.as_ptr().cast(),
            2
        )));
        good!(status(raw::lwt_seg6_adjust_srh(packet, END, 8)));
        good!(status(raw::lwt_seg6_store_bytes(
            packet,
            END,
            padding.as_ptr().cast(),
            8
        )));
        good!(status(raw::lwt_seg6_action(
            packet,
            LOOK_UP,
            output(&mut table),
            4
        )));
    }
    check!(good!(ctx.load::<[u8; 2]>(TAG)) == tag);
    check!(good!(ctx.load::<u8>(41)) == 5);
    Ok(())
}

/// Congestion control that acknowledges more often than it has to.
#[struct_ops]
static EAGER: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: acknowledge,
    name: "rsl_eager",
    flags: 1,
};

#[struct_ops]
fn threshold(_ctx: Context<StructOps>, _socket: KernelPtr<u8>) -> u32 {
    2
}

#[struct_ops]
fn window(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[struct_ops]
fn acknowledge(_ctx: Context<StructOps>, socket: KernelPtr<u8>, _ack: u32, _acked: u32) {
    each(28, repeat(socket));
}

/// The helper always returns zero, so count what the socket sent.
#[inline(always)]
fn repeat(socket: KernelPtr<u8>) -> Checked {
    let segments = || socket.load(field!(tcp_sock.segs_out: u32));
    let next = socket.load(field!(tcp_sock.rcv_nxt: u32));
    let before = segments();

    // SAFETY: Linux passes a live TCP socket that it holds the lock of.
    good!(status(unsafe { raw::tcp_send_ack(object(socket), next) }));
    check!(segments() == before.wrapping_add(1));
    Ok(())
}

#[map]
static MEMORY: Array<[u64; 4]> = Array::new(1);

/// Reach a part of memory through a view of it.
#[syscall]
fn viewed() {
    done(29, view());
}

#[inline(always)]
fn view() -> Checked {
    let slot = some!(MEMORY.slot(0));
    let mut view = MaybeUninit::<[u64; 2]>::uninit();
    let place = view.as_mut_ptr().cast::<c_void>();

    // SAFETY: The view covers one live value, and the verifier checks the
    // size of each part.
    unsafe {
        good!(status(raw::dynptr_from_mem(
            slot.as_ptr().cast(),
            32,
            0,
            place
        )));
        let part = raw::dynptr_data(place, 8, 8).cast::<u64>();
        check!(!part.is_null());
        part.write(9);
        check!(raw::dynptr_data(place, 32, 8).is_null());
        check!((*slot.as_ptr())[1] == 9);
    }
    Ok(())
}

/// Answer a system call without its function.
#[kprobe]
fn refuse(ctx: Context<KProbe>) {
    const ECONNREFUSED: i64 = -111;

    // SAFETY: The helper gets the context of a probe at the first instruction.
    let status = unsafe { raw::override_return(context(&ctx), ECONNREFUSED.cast_unsigned()) };
    note(30, status.cast_unsigned());
}
