//! Call the functions that modules of the kernel define: connection tracking
//! with address translation, flow tables, tunnels, IPsec interfaces, and the
//! congestion control BBR and DCTCP.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Classifier, Context, StructOps, Verdict, Xdp};
use rsl_ebpf::producer::{KernelPtr, Long, field, kernel_has, raw, struct_ops, tc, xdp};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[allow(unused_macros)]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

const ENOENT: i32 = -2;
const EBUSY: i32 = -16;
const EINVAL: i32 = -22;
const EAFNOSUPPORT: i32 = -97;

/// Like `done` for a program that runs many times. The host finds a failure
/// in a second slot, where a later success does not replace it.
fn each(slot: u32, checked: Checked) {
    if let Err(failure) = checked {
        note(slot + 32, failure);
    }
    done(slot, checked);
}

// Connections, which a program makes, changes and finds.

unsafe extern "C" {
    fn bpf_skb_ct_alloc(
        packet: *const u8,
        tuple: *const Tuple,
        tuple_len: u32,
        options: *mut Options,
        options_len: u32,
    ) -> *mut u8;
    fn bpf_skb_ct_lookup(
        packet: *const u8,
        tuple: *const Tuple,
        tuple_len: u32,
        options: *mut Options,
        options_len: u32,
    ) -> *mut u8;
    fn bpf_xdp_ct_alloc(
        frame: *const u8,
        tuple: *const Tuple,
        tuple_len: u32,
        options: *mut Options,
        options_len: u32,
    ) -> *mut u8;
    fn bpf_xdp_ct_lookup(
        frame: *const u8,
        tuple: *const Tuple,
        tuple_len: u32,
        options: *mut Options,
        options_len: u32,
    ) -> *mut u8;
    fn bpf_ct_set_timeout(new: *mut u8, milliseconds: u32);
    fn bpf_ct_set_status(new: *mut u8, status: u32) -> i32;
    fn bpf_ct_set_nat_info(new: *mut u8, address: *mut [u32; 4], port: i32, side: u32) -> i32;
    fn bpf_ct_insert_entry(new: *mut u8) -> *mut u8;
    fn bpf_ct_change_timeout(connection: *mut u8, milliseconds: u32) -> i32;
    fn bpf_ct_change_status(connection: *mut u8, status: u32) -> i32;
    fn bpf_ct_release(connection: *mut u8);
}

/// Addresses and ports of a packet, in network byte order.
#[repr(C)]
struct Tuple {
    source: [u8; 4],
    destination: [u8; 4],
    source_port: [u8; 2],
    destination_port: [u8; 2],
}

/// `bpf_ct_opts` with the zone of the connection.
#[repr(C)]
struct Options {
    network: i32,
    error: i32,
    protocol: u8,
    direction: u8,
    zone: u16,
    zone_direction: u8,
    reserved: [u8; 3],
}

impl Options {
    /// A UDP connection of the packet's own network.
    #[inline(always)]
    const fn new() -> Self {
        Self {
            network: -1,
            error: 0,
            protocol: 17,
            direction: 9,
            zone: 0,
            zone_direction: 0,
            reserved: [0; 3],
        }
    }
}

/// A connection that this program holds.
struct Connection(*mut u8);

impl Connection {
    #[inline(always)]
    fn new(pointer: *mut u8) -> Option<Self> {
        if pointer.is_null() {
            None
        } else {
            Some(Self(pointer))
        }
    }

    #[inline(always)]
    fn pointer(&self) -> KernelPtr<u8> {
        KernelPtr::from_address(self.0 as u64)
    }
}

impl Drop for Connection {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value holds the connection.
        unsafe { bpf_ct_release(self.0) }
    }
}

/// Make a connection whose addresses Linux translates, find it by what the
/// answer to it looks like, and let it end.
macro_rules! track {
    ($context:expr, $alloc:ident, $lookup:ident, $port:expr) => {{
        const SEEN_REPLY: u32 = 1 << 1;
        const ASSURED: u32 = 1 << 2;
        const CONFIRMED: u32 = 1 << 3;
        const TRANSLATED: u64 = 0b11 << 4;
        const SOURCE: u32 = 0;
        const DESTINATION: u32 = 1;
        let context = $context;
        let first = Tuple {
            source: [10, 7, 0, 1],
            destination: [10, 7, 0, 2],
            source_port: u16::to_be_bytes($port),
            destination_port: 53u16.to_be_bytes(),
        };
        let mut options = Options::new();

        // SAFETY: Here and below, the tuple and the options have the layouts
        // and sizes that these functions take, and the context is this
        // program's own.
        let found = unsafe { $lookup(context, &raw const first, 12, &raw mut options, 16) };
        check!(Connection::new(found).is_none());
        check!(options.error == ENOENT);

        let mut from = [u32::from_ne_bytes([10, 7, 0, 3]), 0, 0, 0];
        let mut to = [u32::from_ne_bytes([10, 7, 0, 4]), 0, 0, 0];

        // SAFETY: As above. The new connection goes to `bpf_ct_insert_entry`
        // on every path, which takes it even when it fails.
        let (statuses, connection) = unsafe {
            let new = $alloc(context, &raw const first, 12, &raw mut options, 16);
            if new.is_null() {
                return Err(line!().into());
            }
            bpf_ct_set_timeout(new, 60_000);
            let statuses = [
                bpf_ct_set_status(new, SEEN_REPLY),
                bpf_ct_set_nat_info(new, &raw mut from, 4000, SOURCE),
                bpf_ct_set_nat_info(new, &raw mut to, 5353, DESTINATION),
            ];
            (statuses, bpf_ct_insert_entry(new))
        };
        let connection = some!(Connection::new(connection));
        check!(statuses == [0; 3]);
        let status = connection.pointer().load(field!(nf_conn.status: Long)).get();
        check!(status & TRANSLATED == TRANSLATED);
        check!(status & u64::from(ASSURED) == 0);

        // A program may write this one member.
        // SAFETY: As above, and the program holds the connection.
        unsafe {
            connection.pointer().store(field!(nf_conn.mark: u32), 77);
            check!(bpf_ct_change_status(connection.0, 0) == EBUSY);
            let status = SEEN_REPLY | ASSURED | CONFIRMED;
            check!(bpf_ct_change_status(connection.0, status) == 0);
        }
        drop(connection);

        // The answer goes from the new destination to the new source.
        let answer = Tuple {
            source: [10, 7, 0, 4],
            destination: [10, 7, 0, 3],
            source_port: 5353u16.to_be_bytes(),
            destination_port: 4000u16.to_be_bytes(),
        };

        // SAFETY: As above.
        let found = unsafe { $lookup(context, &raw const answer, 12, &raw mut options, 16) };
        let connection = some!(Connection::new(found));
        check!(options.direction == 1);
        let pointer = connection.pointer();
        check!(pointer.load(field!(nf_conn.mark: u32)) == 77);
        check!(pointer.load(field!(nf_conn.status: Long)).get() & u64::from(ASSURED) != 0);

        // SAFETY: As above.
        check!(unsafe { bpf_ct_change_timeout(connection.0, 0) } == 0);
        drop(connection);

        // SAFETY: As above.
        let found = unsafe { $lookup(context, &raw const first, 12, &raw mut options, 16) };
        check!(Connection::new(found).is_none());
        check!(options.error == ENOENT);
        Ok(())
    }};
}

#[tc]
fn packet(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(0, track_packet(ctx.as_ptr()));
    ctx.pass()
}

#[inline(always)]
fn track_packet(context: *const u8) -> Checked {
    track!(context, bpf_skb_ct_alloc, bpf_skb_ct_lookup, 1000)
}

#[xdp]
fn frame(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(1, track_frame(ctx.as_ptr()));
    ctx.pass()
}

#[inline(always)]
fn track_frame(context: *const u8) -> Checked {
    track!(context, bpf_xdp_ct_alloc, bpf_xdp_ct_lookup, 2000)
}

// Flow tables.

unsafe extern "C" {
    fn bpf_xdp_flow_lookup(
        frame: *const u8,
        flow: *mut [u32; 16],
        error: *mut i32,
        error_len: u32,
    ) -> *mut u8;
}

/// Look for a flow. No table has this device, so there is none.
#[xdp]
fn flow(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(2, absent(ctx.as_ptr()));
    ctx.pass()
}

#[inline(always)]
fn absent(context: *const u8) -> Checked {
    // struct bpf_fib_lookup, which starts with the family and the protocol.
    let mut flow = [0u32; 16];
    let mut error = 0;
    flow[0] = u32::from_ne_bytes([2, 17, 0, 0]);

    // SAFETY: The flow and the error have the sizes that Linux takes.
    let found = unsafe { bpf_xdp_flow_lookup(context, &raw mut flow, &raw mut error, 4) };
    check!(found.is_null() && error == ENOENT);
    flow[0] = u32::from_ne_bytes([99, 17, 0, 0]);

    // SAFETY: As above.
    let found = unsafe { bpf_xdp_flow_lookup(context, &raw mut flow, &raw mut error, 4) };
    check!(found.is_null() && error == EAFNOSUPPORT);
    Ok(())
}

/// Look for the flow of each packet that an interface receives.
#[xdp]
fn flowing(ctx: Context<Xdp>) -> Verdict<Xdp> {
    // Addresses and ports of a UDP packet over IPv4 without options.
    if ctx.read::<[u8; 2]>(12) != Some(0x0800u16.to_be_bytes()) {
        return ctx.pass();
    }
    if let Some(ends) = ctx.read::<[u8; 12]>(26) {
        each(13, find(&ctx, &ends));
    }
    ctx.pass()
}

#[inline(always)]
fn find(ctx: &Context<Xdp>, ends: &[u8; 12]) -> Checked {
    let [a, b, c, d, e, f, g, h, i, j, k, l] = *ends;
    let mut flow = [0u32; 16];
    flow[0] = u32::from_ne_bytes([2, 17, i, j]);
    flow[1] = u32::from_ne_bytes([k, l, 0, 0]);
    flow[2] = ctx.ingress_ifindex();
    flow[4] = u32::from_ne_bytes([a, b, c, d]);
    flow[8] = u32::from_ne_bytes([e, f, g, h]);
    let mut error = 0;

    // SAFETY: The flow and the error have the sizes that Linux takes. An entry
    // of the table has the address of the source behind its first pointer.
    unsafe {
        let context = ctx.as_ptr();
        let found = bpf_xdp_flow_lookup(context, &raw mut flow, &raw mut error, 4);
        check!(!found.is_null());
        check!(found.add(8).cast::<u32>().read() == flow[4]);

        // The same flow with another port does not exist.
        flow[1] = u32::from_ne_bytes([k, !l, 0, 0]);
        let other = bpf_xdp_flow_lookup(context, &raw mut flow, &raw mut error, 4);
        check!(other.is_null() && error == ENOENT);
    }
    Ok(())
}

// Tunnels in UDP packets, and interfaces for IPsec.

unsafe extern "C" {
    fn bpf_skb_set_fou_encap(packet: *const u8, ports: *mut [u16; 2], kind: i32) -> i32;
    fn bpf_skb_get_fou_encap(packet: *const u8, ports: *mut [u16; 2]) -> i32;
    fn bpf_skb_set_xfrm_info(packet: *const u8, interface: *const [u32; 2]) -> i32;
    fn bpf_skb_get_xfrm_info(packet: *const u8, interface: *mut [u32; 2]) -> i32;
}

#[tc]
fn tunnel(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(3, ports(ctx.as_ptr()));
    ctx.pass()
}

#[inline(always)]
fn ports(packet: *const u8) -> Checked {
    const GUE: i32 = 1;
    let mut given = [4000u16.to_be(), 5000u16.to_be()];
    let mut read = [0u16; 2];

    // struct bpf_tunnel_key: ID and remote address come first.
    let mut key = [0u32; 11];
    key[0] = 5;
    key[1] = 0x0a01_0001;

    // SAFETY: The packet is this program's own, and all values have the
    // sizes that these functions take.
    unsafe {
        check!(bpf_skb_get_fou_encap(packet, &raw mut read) == EINVAL);
        check!(bpf_skb_set_fou_encap(packet, &raw mut given, GUE) == EINVAL);
        let set = raw::skb_set_tunnel_key(packet.cast_mut().cast(), (&raw mut key).cast(), 44, 0);
        check!(set == 0);
        check!(bpf_skb_set_fou_encap(packet, &raw mut given, GUE) == 0);
        check!(bpf_skb_get_fou_encap(packet, &raw mut read) == 0);
    }
    check!(read[0] == given[0] && read[1] == given[1]);
    Ok(())
}

#[tc]
fn interface(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(4, protected(ctx.as_ptr()));
    ctx.pass()
}

#[inline(always)]
fn protected(packet: *const u8) -> Checked {
    // Number of the IPsec interface, and of the device below it.
    let given = [7u32, 1];
    let mut read = [0u32; 2];

    // SAFETY: As above.
    unsafe {
        check!(bpf_skb_get_xfrm_info(packet, &raw mut read) == EINVAL);
        check!(bpf_skb_set_xfrm_info(packet, &raw const given) == 0);
        check!(bpf_skb_get_xfrm_info(packet, &raw mut read) == 0);
        check!(bpf_skb_set_xfrm_info(packet, &raw const given) == EINVAL);
    }
    check!(read[0] == 7 && read[1] == 1);
    Ok(())
}

// Congestion control from the functions of two modules.

unsafe extern "C" {
    fn bbr_init(socket: KernelPtr<u8>);
    fn bbr_main(socket: KernelPtr<u8>, ack: u32, flag: i32, sample: KernelPtr<u8>);
    fn bbr_sndbuf_expand(socket: KernelPtr<u8>) -> u32;
    fn bbr_undo_cwnd(socket: KernelPtr<u8>) -> u32;
    fn bbr_cwnd_event_tx_start(socket: KernelPtr<u8>);
    fn bbr_ssthresh(socket: KernelPtr<u8>) -> u32;
    fn bbr_min_tso_segs(socket: KernelPtr<u8>) -> u32;
    fn bbr_tso_segs(socket: KernelPtr<u8>, segment: u32) -> u32;
    fn bbr_set_state(socket: KernelPtr<u8>, state: u8);
    fn dctcp_init(socket: KernelPtr<u8>);
    fn dctcp_update_alpha(socket: KernelPtr<u8>, flags: u32);
    fn dctcp_cwnd_event(socket: KernelPtr<u8>, event: u32);
    fn dctcp_cwnd_event_tx_start(socket: KernelPtr<u8>);
    fn dctcp_ssthresh(socket: KernelPtr<u8>) -> u32;
    fn dctcp_cwnd_undo(socket: KernelPtr<u8>) -> u32;
    fn dctcp_state(socket: KernelPtr<u8>, state: u8);
    fn tcp_reno_cong_avoid(socket: KernelPtr<u8>, ack: u32, acked: u32);
}

/// `TCP_CA_Open`: nothing is lost.
const OPEN: u8 = 0;

/// `TCP_CA_Recovery`: Linux sends again what was lost.
const RECOVERY: u8 = 3;

#[inline(always)]
fn window(socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[inline(always)]
fn threshold(socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_ssthresh: u32))
}

/// Until Linux 7.3 the algorithm gives the least number of segments.
#[struct_ops]
static BBR: tcp_congestion_ops = tcp_congestion_ops {
    init: bbr_begin,
    cong_control: bbr_control,
    sndbuf_expand: bbr_buffer,
    undo_cwnd: bbr_undo,
    cwnd_event_tx_start: bbr_resume,
    ssthresh: bbr_threshold,
    min_tso_segs: bbr_least,
    set_state: bbr_state,
    name: "rsl_bbr",
};

/// From Linux 7.4 it gives the number itself.
#[struct_ops]
static BBR_EXACT: tcp_congestion_ops = tcp_congestion_ops {
    init: bbr_begin,
    cong_control: bbr_control,
    sndbuf_expand: bbr_buffer,
    undo_cwnd: bbr_undo,
    cwnd_event_tx_start: bbr_resume,
    ssthresh: bbr_threshold,
    tso_segs: bbr_segments,
    set_state: bbr_state,
    name: "rsl_bbr",
};

#[struct_ops]
fn bbr_begin(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: This and all functions below get the socket from Linux.
    unsafe { bbr_init(socket) };
    note(5, 1);
}

#[struct_ops]
fn bbr_control(
    _ctx: Context<StructOps>,
    socket: KernelPtr<u8>,
    ack: u32,
    flag: i32,
    sample: KernelPtr<u8>,
) {
    // SAFETY: As above, and the sample also comes from Linux.
    unsafe { bbr_main(socket, ack, flag, sample) };
    each(6, steady(socket));
}

/// Call what Linux itself calls only after a loss.
#[inline(always)]
fn steady(socket: KernelPtr<u8>) -> Checked {
    let before = window(socket);
    check!(before >= 4);

    // SAFETY: As above.
    unsafe {
        check!(bbr_sndbuf_expand(socket) == 3);
        if kernel_has!(fn bbr_min_tso_segs) {
            check!(matches!(bbr_min_tso_segs(socket), 1 | 2));
        }
        if kernel_has!(fn bbr_tso_segs) {
            check!(bbr_tso_segs(socket, 1000) >= 1);
        }
        check!(bbr_ssthresh(socket) == threshold(socket));
        check!(bbr_undo_cwnd(socket) == before);
        bbr_set_state(socket, OPEN);
    }
    check!(window(socket) == before);
    Ok(())
}

#[struct_ops]
fn bbr_buffer(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { bbr_sndbuf_expand(socket) }
}

#[struct_ops]
fn bbr_undo(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { bbr_undo_cwnd(socket) }
}

/// The connection sends after a pause.
#[struct_ops]
fn bbr_resume(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: As above.
    unsafe { bbr_cwnd_event_tx_start(socket) };
    note(7, 1);
}

#[struct_ops]
fn bbr_threshold(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { bbr_ssthresh(socket) }
}

#[struct_ops]
fn bbr_least(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    if kernel_has!(fn bbr_min_tso_segs) {
        // SAFETY: As above.
        unsafe { bbr_min_tso_segs(socket) }
    } else {
        0
    }
}

#[struct_ops]
fn bbr_segments(_ctx: Context<StructOps>, socket: KernelPtr<u8>, segment: u32) -> u32 {
    if kernel_has!(fn bbr_tso_segs) {
        // SAFETY: As above.
        unsafe { bbr_tso_segs(socket, segment) }
    } else {
        0
    }
}

#[struct_ops]
fn bbr_state(_ctx: Context<StructOps>, socket: KernelPtr<u8>, state: u8) {
    // SAFETY: As above.
    unsafe { bbr_set_state(socket, state) };
}

#[struct_ops]
static DCTCP: tcp_congestion_ops = tcp_congestion_ops {
    init: dctcp_begin,
    in_ack_event: dctcp_acknowledged,
    cwnd_event: dctcp_event,
    cwnd_event_tx_start: dctcp_resume,
    ssthresh: dctcp_threshold,
    cong_avoid: dctcp_grow,
    undo_cwnd: dctcp_undo,
    set_state: dctcp_change,
    // TCP_CONG_NEEDS_ECN
    flags: 2,
    name: "rsl_dctcp",
};

/// Start only where both ends mark congestion. Otherwise Linux would put its
/// own structure in the place of this one, behind the back of the link.
#[struct_ops]
fn dctcp_begin(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    const MARKS: u8 = 1;
    if socket.load(field!(tcp_sock.ecn_flags: u8)) & MARKS != 0 {
        // SAFETY: As above.
        unsafe { dctcp_init(socket) };
        note(8, 1);
    }
}

#[struct_ops]
fn dctcp_acknowledged(_ctx: Context<StructOps>, socket: KernelPtr<u8>, flags: u32) {
    // SAFETY: As above.
    unsafe { dctcp_update_alpha(socket, flags) };
    note(9, 1);
}

#[struct_ops]
fn dctcp_event(_ctx: Context<StructOps>, socket: KernelPtr<u8>, event: u32) {
    // SAFETY: As above.
    unsafe { dctcp_cwnd_event(socket, event) };
    note(10, 1);
}

#[struct_ops]
fn dctcp_resume(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: As above.
    unsafe { dctcp_cwnd_event_tx_start(socket) };
    note(11, 1);
}

#[struct_ops]
fn dctcp_threshold(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { dctcp_ssthresh(socket) }
}

#[struct_ops]
fn dctcp_undo(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { dctcp_cwnd_undo(socket) }
}

#[struct_ops]
fn dctcp_change(_ctx: Context<StructOps>, socket: KernelPtr<u8>, state: u8) {
    // SAFETY: As above.
    unsafe { dctcp_state(socket, state) };
}

#[struct_ops]
fn dctcp_grow(_ctx: Context<StructOps>, socket: KernelPtr<u8>, ack: u32, acked: u32) {
    // SAFETY: As above.
    unsafe { tcp_reno_cong_avoid(socket, ack, acked) };
    each(12, reaction(socket));
}

/// Pretend a loss, and undo what it did.
#[inline(always)]
fn reaction(socket: KernelPtr<u8>) -> Checked {
    let before = window(socket);
    let limit = threshold(socket);

    // SAFETY: As above.
    unsafe {
        let less = dctcp_ssthresh(socket);
        check!(less >= 2 && less <= before);
        check!(dctcp_cwnd_undo(socket) == before);
        dctcp_state(socket, RECOVERY);
    }
    check!(threshold(socket) == (before / 2).max(2));

    // SAFETY: Linux lets congestion control choose the threshold.
    unsafe { socket.store(field!(tcp_sock.snd_ssthresh: u32), limit) };
    check!(threshold(socket) == limit);
    Ok(())
}
