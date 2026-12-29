//! Call the kernel's functions that only programs at certain hooks may use.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use rsl_ebpf::producer::context::{
    BtfTracePoint, CgroupEgress, CgroupSockAddr, Classifier, Context, FSession, Iterator,
    KProbeSession, SockOps, TcxEgress, TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    Array, KernelPtr, Long, cgroup_connect_unix, cgroup_egress, fentry, field, fsession, iter,
    kprobe_session, lsm, map, raw, sockops, syscall, task, tc, tcx_egress, tcx_ingress, tp_btf,
    xdp,
};

#[path = "../level.rs"]
mod level;
#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use level::socket_level;
use notes::note;

rsl_ebpf::object!(license: "GPL");

type Any = *mut c_void;

unsafe extern "C" {
    fn bpf_set_dentry_xattr(
        entry: Any,
        name: *const c_char,
        value: *const c_void,
        flags: i32,
    ) -> i32;
    fn bpf_get_dentry_xattr(entry: Any, name: *const c_char, value: *const c_void) -> i32;
    fn bpf_remove_dentry_xattr(entry: Any, name: *const c_char) -> i32;
    fn bpf_get_task_exe_file(task: Any) -> Any;
    fn bpf_put_file(file: Any);
    fn bpf_path_d_path(path: Any, to: *mut [u64; 2], size: usize) -> i32;
    fn bpf_get_fsverity_digest(file: Any, digest: *const c_void) -> i32;
    fn bpf_real_data_inode(file: Any) -> Any;
    fn bpf_sock_read_xattr(socket: Any, name: *const c_char, value: *const c_void) -> i32;

    fn bpf_modify_return_test_tp(number: i32) -> i32;
    fn css_rstat_updated(group: Any, cpu: i32);
    fn css_rstat_flush(group: Any);
    fn bpf_sock_destroy(socket: Any) -> i32;

    fn bpf_cast_to_kern_ctx(context: Any) -> Any;
    fn bpf_dynptr_slice_rdwr(view: *const c_void, offset: u64, copy: Any, size: u64) -> Any;
    fn bpf_sk_assign_tcp_reqsk(packet: Any, listener: Any, terms: *const Terms, size: i32) -> i32;
    fn bpf_icmp_send(packet: Any, kind: i32, code: i32) -> i32;
    fn bpf_sock_addr_set_sun_path(context: Any, path: *const [u8; 12], size: u32) -> i32;
    fn bpf_sock_ops_enable_tx_tstamp(context: Any, flags: u64) -> i32;

    fn bpf_xdp_metadata_rx_hash(context: Any, hash: *mut u32, kind: *mut u32) -> i32;
    fn bpf_xdp_metadata_rx_timestamp(context: Any, time: *mut u64) -> i32;
    fn bpf_xdp_metadata_rx_vlan_tag(context: Any, protocol: *mut u16, tag: *mut u16) -> i32;
    fn bpf_xdp_pull_data(context: Any, length: u32) -> i32;
    fn bpf_xdp_get_xfrm_state(context: Any, wanted: *mut Wanted, size: u32) -> Any;
    fn bpf_xdp_xfrm_state_release(state: Any);
}

#[map]
static BUFFER: Array<[u32; 2]> = Array::new(1);

/// A file gets a label, which is read and removed again.
#[lsm(inode_getxattr, sleepable)]
fn labels(entry: KernelPtr<u8>, _name: KernelPtr<u8>) -> i32 {
    done(0, label(entry.address() as Any));
    0
}

#[inline(always)]
fn label(entry: Any) -> Checked {
    let name = c"security.bpf.rsl".as_ptr();
    let slot = some!(BUFFER.slot(0));
    let word = some!(slot.at(0));
    word.set(77);

    // SAFETY: The hook holds the entry, and the view is as long as its slot.
    good!(slot.bytes(|view| unsafe {
        let view = view.as_ptr();
        code(bpf_set_dentry_xattr(entry, name, view, 0))?;
        word.set(0);
        if bpf_get_dentry_xattr(entry, name, view) != 8 {
            return Err(1);
        }
        code(bpf_remove_dentry_xattr(entry, name))?;
        // ENODATA.
        if bpf_get_dentry_xattr(entry, name, view) != -61 {
            return Err(2);
        }
        Ok(())
    }));
    check!(word.get() == 77);
    Ok(())
}

#[inline(always)]
fn code(result: i32) -> Result<(), i64> {
    if result < 0 {
        Err(result.into())
    } else {
        Ok(())
    }
}

/// Name the program that opens a file, and find the file's data.
#[lsm(file_post_open, sleepable)]
fn opened(file: KernelPtr<u8>, _access: i32) -> i32 {
    done(1, open(file));
    0
}

#[inline(always)]
fn open(file: KernelPtr<u8>) -> Checked {
    let mut path = [0u64; 2];

    // SAFETY: The program's file is given back once, and its path is inside
    // of it. The text fits into the buffer.
    let length = unsafe {
        let own = some!(NonNull::new(bpf_get_task_exe_file(
            task::<u8>().address() as Any
        )));
        let inside =
            KernelPtr::<u8>::from_address(own.as_ptr() as u64).at(field!(file.__f_path.mnt: Long));
        let length = bpf_path_d_path(inside.address() as Any, &raw mut path, 16);
        bpf_put_file(own.as_ptr());
        length
    };
    check!(length == 6);
    check!(u64::from_le(path[0]) & 0xffff_ffff_ffff == u64::from_le_bytes(*b"/init\0\0\0"));

    // SAFETY: The hook holds the file.
    let data = some!(NonNull::new(unsafe {
        bpf_real_data_inode(file.address() as Any)
    }));
    check!(data.as_ptr() as u64 == file.load(field!(file.f_inode: Long)).get());
    Ok(())
}

/// Room for a digest of 32 bytes behind its algorithm and size.
#[map]
static DIGEST: Array<[u32; 10]> = Array::new(1);

/// Read the digest that the kernel has for a protected file.
#[lsm(file_post_open, sleepable)]
fn measured(file: KernelPtr<u8>, _access: i32) -> i32 {
    let Some(slot) = DIGEST.slot(0) else {
        return 0;
    };

    // SAFETY: The hook holds the file.
    let status = slot.bytes(|view| unsafe {
        Ok(bpf_get_fsverity_digest(
            file.address() as Any,
            view.as_ptr(),
        ))
    });
    note(19, status.map_or(1, |status| status.unsigned_abs().into()));
    0
}

/// Read what the host wrote at its socket.
#[lsm(socket_connect, sleepable)]
fn connecting(socket: KernelPtr<u8>) -> i32 {
    done(2, marked(socket.address() as Any));
    0
}

#[inline(always)]
fn marked(socket: Any) -> Checked {
    let slot = some!(BUFFER.slot(0));

    // SAFETY: The hook holds the socket.
    good!(slot.bytes(|view| unsafe {
        match bpf_sock_read_xattr(socket, c"user.rsl".as_ptr(), view.as_ptr()) {
            4 => Ok(()),
            code => Err(code.into()),
        }
    }));
    check!(some!(slot.at(0)).get() == u32::from_ne_bytes(*b"left"));
    Ok(())
}

/// Pass a number from the entry of a function to its return.
#[fsession(bpf_fentry_test1)]
fn both(ctx: Context<FSession>, argument: i32) {
    let shared = ctx.shared();
    if ctx.is_return() {
        note(3, shared.get());
    } else {
        shared.set(40 + u64::from(argument.cast_unsigned()));
    }
}

#[kprobe_session]
fn probes(ctx: Context<KProbeSession>) -> Verdict<KProbeSession> {
    let shared = ctx.shared();
    if ctx.is_return() {
        note(4, shared.get());
    } else {
        shared.set(50);
    }
    ctx.follow()
}

/// Reach the tracepoint below.
#[syscall]
fn fires() {
    // SAFETY: The function only passes the number on.
    let result = unsafe { bpf_modify_return_test_tp(9) };
    note(5, result.cast_unsigned().into());
}

#[tp_btf(bpf_trigger_tp)]
fn fired(_ctx: Context<BtfTracePoint>, number: i32) {
    note(6, number.cast_unsigned().into());
}

/// The cgroup whose numbers `refresh` brings up to date.
#[map]
static STALE: Array<u64> = Array::new(1);

/// Say that a cgroup has new numbers, and make Linux collect them. Linux
/// calls `bpf_rstat_flush` for each cgroup that has some.
#[fentry(bpf_fentry_test1, sleepable)]
fn refresh() {
    done(7, refreshed());
}

/// Linux collects the numbers of one cgroup from one CPU.
#[fentry(bpf_rstat_flush)]
fn collects(group: KernelPtr<u8>, _above: KernelPtr<u8>, cpu: i32) {
    let node = KernelPtr::<u8>::from_address(group.load(field!(cgroup.kn: Long)).get());
    if STALE.get(0) == Some(node.load(field!(kernfs_node.id: u64))) {
        note(20, u64::from(cpu.cast_unsigned()));
    }
}

#[inline(always)]
fn refreshed() -> Checked {
    // SAFETY: The helper has no arguments, and the current task's group stays
    // while the task runs in it.
    unsafe {
        let group = some!(rsl_ebpf::producer::Cgroup::from_id(some!(STALE.get(0))));
        let state = group.pointer().address() as Any;

        // Only the update of CPU 1 gives the flush after it something to do.
        css_rstat_flush(state);
        css_rstat_updated(state, -1);
        css_rstat_flush(state);
        css_rstat_updated(state, 1);
        css_rstat_flush(state);
        css_rstat_flush(state);
    }
    Ok(())
}

/// End the host's connection.
#[iter(tcp)]
fn ends(_ctx: Context<Iterator>, socket: KernelPtr<u8>) {
    if socket.address() == 0 {
        return;
    }
    let state = socket.load(field!(sock_common.skc_state: u8));
    let family = socket.load(field!(sock_common.skc_family: u16));
    if state == 1 && family == 2 {
        // SAFETY: The iterator holds the socket and its lock.
        let result = unsafe { bpf_sock_destroy(socket.address() as Any) };
        note(8, u64::from(result.unsigned_abs()));
    }
}

/// Exchange the first bytes of a packet in place.
#[tc]
fn slices(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(9, slice(&ctx));
    ctx.pass()
}

#[inline(always)]
fn slice(ctx: &Context<Classifier>) -> Checked {
    let mut copy = [0u32; 2];
    good!(ctx.bytes(|packet| {
        // SAFETY: The place is in the packet, or it is the copy, which is as
        // long as the call says.
        let place = unsafe {
            bpf_dynptr_slice_rdwr(packet.as_ptr(), 0, (&raw mut copy).cast(), 8).cast::<u8>()
        };
        let Some(place) = NonNull::new(place) else {
            return Err(1);
        };

        // SAFETY: As above.
        unsafe { place.add(1).write_volatile(0xaa) };
        Ok(())
    }));

    // The kernel's own form of the packet knows its length too.
    // SAFETY: This is the live context.
    let inner = unsafe { bpf_cast_to_kern_ctx(ctx.as_ptr().cast_mut().cast()) };
    let inner = KernelPtr::<u8>::from_address(inner as u64);
    check!(inner.load(field!(sk_buff.len: u32)) == ctx.packet_len());
    Ok(())
}

/// The kernel's `struct bpf_tcp_req_attrs`.
#[repr(C)]
struct Terms {
    value: u32,
    echo: u32,
    segment: u16,
    scales: [u8; 2],
    options: [u8; 5],
    reserved: [u8; 3],
}

const LISTENER: u16 = 6100;

/// Accept the last packet of a handshake with terms of our own.
#[tcx_ingress]
fn accepts(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    const ACK: u8 = 0x10;
    let last = ctx.load(36) == Ok(LISTENER.to_be_bytes()) && ctx.load(47) == Ok(ACK);
    if last && ctx.packet_len() == 14 + 20 + 20 {
        note(10, accept(&ctx));
    }
    ctx.pass()
}

/// Returns zero, or what failed.
#[inline(always)]
fn accept(ctx: &Context<TcxIngress>) -> u64 {
    // Two addresses and two ports, all as in the packet.
    let [high, low] = [0x7f00u16.to_be(), 1u16.to_be()];
    let mut tuple = [high, low, high, low, 0, LISTENER.to_be()];
    let terms = Terms {
        value: 0,
        echo: 0,
        segment: 600,
        scales: [0; 2],
        options: [0; 5],
        reserved: [0; 3],
    };
    let packet: Any = ctx.as_ptr().cast_mut().cast();

    // SAFETY: The sizes are those of the values, and the socket is released
    // once on every way out.
    unsafe {
        let socket = raw::skc_lookup_tcp(packet, (&raw mut tuple).cast(), 12, u64::MAX, 0);
        if socket.is_null() {
            return 1;
        }
        let listener = raw::skc_to_tcp_sock(socket);
        let result = if listener.is_null() {
            2
        } else {
            bpf_sk_assign_tcp_reqsk(packet, listener, &raw const terms, 20)
        };
        raw::sk_release(socket);
        u64::from(result.unsigned_abs())
    }
}

/// Answer a datagram with a report that a filter stopped it.
#[cgroup_egress]
fn refuses(ctx: Context<CgroupEgress>) -> Verdict<CgroupEgress> {
    const UNREACHABLE: i32 = 3;
    const FILTERED: i32 = 13;
    if ctx.load(22) == Ok(6101u16.to_be_bytes()) {
        // SAFETY: This is the live context.
        let result =
            unsafe { bpf_icmp_send(ctx.as_ptr().cast_mut().cast(), UNREACHABLE, FILTERED) };
        note(11, u64::from(result.unsigned_abs()));
    }
    ctx.pass()
}

/// Send a client to another Unix socket.
#[cgroup_connect_unix]
fn redirects(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    let path = *b"/files/there";

    // SAFETY: This is the live context, and the path is as long as the call
    // says.
    let result = unsafe {
        let inner = bpf_cast_to_kern_ctx(ctx.as_ptr().cast_mut().cast());
        bpf_sock_addr_set_sun_path(inner, &raw const path, 12)
    };
    note(12, u64::from(result.unsigned_abs()));
    ctx.allow()
}

/// Ask for the times at which Linux handles what a connection sends.
#[sockops]
fn times(ctx: Context<SockOps>) {
    const ACTIVE_ESTABLISHED: u32 = 4;
    const ACKNOWLEDGED: u32 = 19;
    const SENT: u32 = 20;
    const SK_BPF_CB_FLAGS: i32 = 1009;
    match ctx.operation() {
        ACTIVE_ESTABLISHED => {
            let _ = ctx.set_socket_option(socket_level(), SK_BPF_CB_FLAGS, &1u32);
        }
        SENT => {
            // SAFETY: This is the live context.
            let result = unsafe {
                let inner = bpf_cast_to_kern_ctx(ctx.as_ptr().cast_mut().cast());
                bpf_sock_ops_enable_tx_tstamp(inner, 0)
            };
            note(13, u64::from(result.unsigned_abs()));
        }
        ACKNOWLEDGED => note(14, 0),
        _ => {}
    }
}

/// Give a packet the number of a virtual network, outside of its data.
#[tcx_egress]
fn tags(ctx: Context<TcxEgress>) -> Verdict<TcxEgress> {
    let _ = ctx.push_vlan(0x8100, 42);
    ctx.pass()
}

/// Read what the network card knows about a packet.
#[xdp]
fn described(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(15, describe(ctx.as_ptr().cast_mut().cast()));
    ctx.drop()
}

#[inline(always)]
fn describe(context: Any) -> Checked {
    const PORTS_TOO: u32 = 1 << 3;
    let (mut hash, mut kind) = (0u32, 0u32);
    let mut time = 1u64;
    let (mut protocol, mut tag) = (0u16, 0u16);

    // SAFETY: This is the live context, and every place has the right size.
    unsafe {
        good!(code(bpf_xdp_metadata_rx_hash(
            context,
            &raw mut hash,
            &raw mut kind
        )));
        good!(code(bpf_xdp_metadata_rx_timestamp(context, &raw mut time)));
        good!(code(bpf_xdp_metadata_rx_vlan_tag(
            context,
            &raw mut protocol,
            &raw mut tag
        )));
    }
    check!(hash != 0 && kind == PORTS_TOO);
    check!(time == 0);
    check!(protocol == 0x8100u16.to_be() && tag == 42);
    Ok(())
}

/// Bring bytes of the second part of a packet into the first one.
#[xdp(frags)]
fn pulls(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(16, pull(&ctx));
    ctx.pass()
}

#[inline(always)]
fn pull(ctx: &Context<Xdp>) -> Checked {
    // The host lets the first part end at 3000, though it has room for more.
    check!(ctx.read::<u32>(3008).is_none());

    // SAFETY: This is the live context.
    good!(code(unsafe {
        bpf_xdp_pull_data(ctx.as_ptr().cast_mut().cast(), 3016)
    }));
    check!(ctx.read::<u32>(3008) == Some(0x0505_0505));
    Ok(())
}

/// The kernel's `struct bpf_xfrm_state_opts`.
#[repr(C)]
struct Wanted {
    error: i32,
    network: i32,
    mark: u32,
    to: [u32; 4],
    index: u32,
    protocol: u8,
    unused: u8,
    family: u16,
}

/// Number of the protection that the host set up.
const PROTECTION: u32 = 0x1234;

const LOCAL: u32 = u32::from_ne_bytes([127, 0, 0, 1]);

/// Look up how IPsec protects packets to this host.
#[xdp]
fn protections(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(17, protection(ctx.as_ptr().cast_mut().cast()));
    ctx.pass()
}

#[inline(always)]
fn protection(context: Any) -> Checked {
    let mut wanted = Wanted {
        error: 0,
        network: -1,
        mark: 0,
        to: [LOCAL, 0, 0, 0],
        index: PROTECTION.to_be(),
        protocol: 50,
        unused: 0,
        family: 2,
    };

    // SAFETY: The question has the right size, and the state is released
    // once.
    unsafe {
        let state = bpf_xdp_get_xfrm_state(context, &raw mut wanted, 36);
        let Some(state) = NonNull::new(state) else {
            return Err(u64::from(line!()) | u64::from(wanted.error.cast_unsigned()) << 32);
        };
        let state = state.as_ptr();
        let from =
            KernelPtr::<u8>::from_address(state as u64).load(field!(xfrm_state.props.reqid: u32));
        bpf_xdp_xfrm_state_release(state);
        check!(from == 7);
        wanted.index = 1;
        let state = bpf_xdp_get_xfrm_state(context, &raw mut wanted, 36);
        if let Some(state) = NonNull::new(state) {
            bpf_xdp_xfrm_state_release(state.as_ptr());
            return Err(line!().into());
        }
        // ENOENT.
        check!((&raw const wanted.error).read_volatile() == -2);
    }
    Ok(())
}

/// See a packet that came out of a protected one.
#[tcx_ingress]
fn protected(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.load(36) == Ok(6102u16.to_be_bytes()) {
        done(18, unwrapped(ctx.as_ptr().cast_mut().cast()));
    }
    ctx.pass()
}

#[inline(always)]
fn unwrapped(packet: Any) -> Checked {
    let mut state = [0u32; 7];
    let to: Any = (&raw mut state).cast();

    // SAFETY: The size is that of the kernel's `struct bpf_xfrm_state`.
    good!(code(
        unsafe { raw::skb_get_xfrm_state(packet, 0, to, 28, 0) } as i32
    ));
    check!(state[0] == 7);
    check!(state[1] == PROTECTION.to_be());

    // The family takes the first half of this word.
    let [family, zero] = 2u16.to_ne_bytes();
    check!(state[2] == u32::from_ne_bytes([family, zero, 0, 0]));
    check!(state[3] == LOCAL);
    Ok(())
}
