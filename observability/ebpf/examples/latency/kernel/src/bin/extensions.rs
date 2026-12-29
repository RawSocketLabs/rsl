//! Call the kernel's functions that only structures of functions may call: a
//! queue that delays packets, congestion control built from the kernel's own,
//! a request from inside io_uring, and reports of an input device.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::mem;
use core::ptr::NonNull;

use rsl_ebpf::fields::Name;
use rsl_ebpf::producer::bytes::Bytes;
use rsl_ebpf::producer::context::{Context, StructOps, Syscall};
use rsl_ebpf::producer::{
    Array, Held, KernelPtr, Owner, field, kernel_has, map, monotonic_ns, struct_ops, syscall,
};
use rsl_ebpf::{Kept, Plain};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

/// Like `done` for a program that runs many times. The host finds a failure
/// in a second slot, where a later success does not replace it.
fn each(slot: u32, checked: Checked) {
    if let Err(failure) = checked {
        note(slot + 32, failure);
    }
    done(slot, checked);
}

// A queue that holds one packet for a while.

unsafe extern "C" {
    fn bpf_skb_get_hash(packet: KernelPtr<u8>) -> u32;
    fn bpf_kfree_skb(packet: *mut c_void);
    fn bpf_qdisc_skb_drop(packet: *mut c_void, list: KernelPtr<u8>);
    fn bpf_qdisc_watchdog_schedule(queue: KernelPtr<u8>, time: u64, slack: u64);
    fn bpf_qdisc_bstats_update(queue: KernelPtr<u8>, packet: *const c_void);
}

/// Ethernet, IPv4 and UDP headers.
const HEADERS: u32 = 42;

/// How long a packet with at most five bytes of data waits.
const SHORT: u64 = 20_000_000;

/// How long any other packet waits, which is until the queue ends.
const LONG: u64 = 3_600_000_000_000;

/// A packet that belongs to this program.
struct Packet(NonNull<c_void>);

impl Owner for Packet {
    const TARGET: Name = Name::kernel("sk_buff");
}

// SAFETY: Both directions keep the pointer, and the drop frees it once.
unsafe impl Held for Packet {
    type View = ();

    #[inline(always)]
    fn into_raw(self) -> NonNull<c_void> {
        let raw = self.0;
        mem::forget(self);
        raw
    }

    #[inline(always)]
    unsafe fn from_raw(raw: NonNull<c_void>) -> Self {
        Self(raw)
    }

    #[inline(always)]
    unsafe fn view(_raw: NonNull<c_void>) {}
}

impl Drop for Packet {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value owns the packet.
        unsafe { bpf_kfree_skb(self.0.as_ptr()) }
    }
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Waiting {
    packet: Kept<Packet>,

    /// When the packet may leave.
    due: u64,
}

#[map]
static WAITING: Array<Waiting> = Array::new(1);

#[struct_ops]
static LATE: Qdisc_ops = Qdisc_ops {
    enqueue: keep,
    dequeue: release,
    init: prepare,
    reset: clear,
    destroy,
    id: "rsl_late",
};

#[struct_ops]
fn prepare() -> i32 {
    0
}

#[struct_ops]
fn destroy() {}

/// Keep the newest packet, and drop the one that waited before it.
#[struct_ops]
fn keep(
    _ctx: Context<StructOps>,
    packet: KernelPtr<u8>,
    queue: KernelPtr<u8>,
    list: KernelPtr<u8>,
) -> i32 {
    each(0, examine(packet));
    let len = packet.load(field!(sk_buff.len: u32));

    // SAFETY: Linux passes a packet, which belongs to this function.
    let packet = unsafe { NonNull::new_unchecked(packet.address() as *mut c_void) };
    let Some(waiting) = WAITING.slot(0) else {
        // SAFETY: As above.
        unsafe { bpf_qdisc_skb_drop(packet.as_ptr(), list) };
        return 1;
    };
    let waiting = waiting.parts();
    let wait = if len > HEADERS + 5 { LONG } else { SHORT };
    waiting.due.set(monotonic_ns() + wait);
    if let Some(older) = waiting.packet.replace(Packet(packet)) {
        note(1, 1);

        // SAFETY: The exchange made the older packet this function's own.
        unsafe { bpf_qdisc_skb_drop(older.into_raw().as_ptr(), list) };
    } else {
        // SAFETY: Linux lets a queue count its packets.
        unsafe { queue.store(field!(Qdisc.q.qlen: u32), 1) };
    }
    0
}

#[inline(always)]
fn examine(packet: KernelPtr<u8>) -> Checked {
    // SAFETY: Linux passes a packet.
    let [first, second] = unsafe { [bpf_skb_get_hash(packet), bpf_skb_get_hash(packet)] };
    check!(first != 0 && first == second);
    let data = Bytes::of_packet(packet, |bytes| bytes.read::<[u8; 5]>(HEADERS.into()));
    check!(good!(data) == *b"hello");
    Ok(())
}

/// Let the packet go when its time has come, and otherwise ask again then.
#[struct_ops]
fn release(_ctx: Context<StructOps>, queue: KernelPtr<u8>) -> KernelPtr<u8> {
    let nothing = KernelPtr::from_address(0);
    let len = field!(Qdisc.q.qlen: u32);
    let Some(waiting) = WAITING.slot(0) else {
        return nothing;
    };
    let waiting = waiting.parts();
    if queue.load(len) == 0 {
        return nothing;
    }
    let due = waiting.due.get();
    if monotonic_ns() < due {
        // SAFETY: This is the queue that Linux passed.
        unsafe { bpf_qdisc_watchdog_schedule(queue, due, 0) };
        note(2, 1);
        return nothing;
    }
    let Some(packet) = waiting.packet.take() else {
        return nothing;
    };
    let packet = packet.into_raw().as_ptr();
    let packets = field!(Qdisc.bstats.packets: u64);
    let before = queue.load(packets);

    // SAFETY: The queue and the packet are alive, and Linux lets a queue
    // count its packets.
    unsafe {
        bpf_qdisc_bstats_update(queue, packet);
        queue.store(len, 0);
    }
    note(3, queue.load(packets).wrapping_sub(before));
    KernelPtr::from_address(packet as u64)
}

#[struct_ops]
fn clear(_ctx: Context<StructOps>, queue: KernelPtr<u8>) {
    if let Some(waiting) = WAITING.slot(0)
        && let Some(packet) = waiting.parts().packet.take()
    {
        drop(packet);
        note(4, 1);
    }

    // SAFETY: As above.
    unsafe { queue.store(field!(Qdisc.q.qlen: u32), 0) };
}

// Congestion control from the kernel's own functions.

unsafe extern "C" {
    fn tcp_reno_ssthresh(socket: KernelPtr<u8>) -> u32;
    fn tcp_reno_cong_avoid(socket: KernelPtr<u8>, ack: u32, acked: u32);
    fn tcp_reno_undo_cwnd(socket: KernelPtr<u8>) -> u32;
    fn tcp_slow_start(socket: KernelPtr<u8>, acked: u32) -> u32;
    fn tcp_cong_avoid_ai(socket: KernelPtr<u8>, window: u32, acked: u32);
    fn cubictcp_init(socket: KernelPtr<u8>);
    fn cubictcp_recalc_ssthresh(socket: KernelPtr<u8>) -> u32;
    fn cubictcp_cong_avoid(socket: KernelPtr<u8>, ack: u32, acked: u32);
    fn cubictcp_state(socket: KernelPtr<u8>, state: u8);
    fn cubictcp_cwnd_event_tx_start(socket: KernelPtr<u8>);
    fn cubictcp_acked(socket: KernelPtr<u8>, sample: KernelPtr<u8>);
}

#[struct_ops]
static RENO: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: halve,
    undo_cwnd: undo,
    cong_avoid: reno,
    name: "rsl_reno",
};

#[struct_ops]
static CUBIC: tcp_congestion_ops = tcp_congestion_ops {
    init: begin,
    ssthresh: shrink,
    undo_cwnd: undo,
    cong_avoid: cubic,
    set_state: state,
    cwnd_event_tx_start: resume,
    pkts_acked: sample,
    name: "rsl_cubic",
};

#[inline(always)]
fn window(socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[struct_ops]
fn halve(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: This and all functions below get the socket from Linux.
    unsafe { tcp_reno_ssthresh(socket) }
}

#[struct_ops]
fn undo(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { tcp_reno_undo_cwnd(socket) }
}

#[struct_ops]
fn reno(_ctx: Context<StructOps>, socket: KernelPtr<u8>, ack: u32, acked: u32) {
    each(5, grow(socket, ack, acked));
}

#[inline(always)]
fn grow(socket: KernelPtr<u8>, ack: u32, acked: u32) -> Checked {
    let start = window(socket);
    let prior = socket.load(field!(tcp_sock.prior_cwnd: u32));

    // SAFETY: As above.
    unsafe {
        check!(tcp_reno_ssthresh(socket) == (start / 2).max(2));
        check!(tcp_reno_undo_cwnd(socket) == start.max(prior));
        tcp_reno_cong_avoid(socket, ack, acked);
    }
    let before = window(socket);
    check!(before >= start);

    // Without a loss, the threshold is out of reach and takes every segment.
    let threshold = socket.load(field!(tcp_sock.snd_ssthresh: u32));
    let limit = socket.load(field!(tcp_sock.snd_cwnd_clamp: u32));
    check!(threshold > before + 2 && limit > before + 4);

    // SAFETY: As above.
    let rest = unsafe { tcp_slow_start(socket, 2) };
    check!(rest == 0);
    check!(window(socket) == before + 2);

    // One segment more for each one that was received.
    // SAFETY: As above.
    unsafe { tcp_cong_avoid_ai(socket, 1, 2) };
    check!(window(socket) >= before + 4);

    // SAFETY: Linux lets congestion control choose the window.
    unsafe { socket.store(field!(tcp_sock.snd_cwnd: u32), before) };
    Ok(())
}

#[struct_ops]
fn begin(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: As above.
    unsafe { cubictcp_init(socket) };
    note(6, 1);
}

#[struct_ops]
fn shrink(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    // SAFETY: As above.
    unsafe { cubictcp_recalc_ssthresh(socket) }
}

#[struct_ops]
fn state(_ctx: Context<StructOps>, socket: KernelPtr<u8>, state: u8) {
    // SAFETY: As above.
    unsafe { cubictcp_state(socket, state) };
}

/// The connection sends after a pause.
#[struct_ops]
fn resume(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: As above.
    unsafe { cubictcp_cwnd_event_tx_start(socket) };
    note(7, 1);
}

#[struct_ops]
fn sample(_ctx: Context<StructOps>, socket: KernelPtr<u8>, sample: KernelPtr<u8>) {
    // SAFETY: As above, and the sample also comes from Linux.
    unsafe { cubictcp_acked(socket, sample) };
    note(8, 1);
}

#[struct_ops]
fn cubic(_ctx: Context<StructOps>, socket: KernelPtr<u8>, ack: u32, acked: u32) {
    each(9, advance(socket, ack, acked));
}

#[inline(always)]
fn advance(socket: KernelPtr<u8>, ack: u32, acked: u32) -> Checked {
    /// `TCP_CA_Loss`.
    const LOSS: u8 = 4;
    let before = window(socket);

    // SAFETY: As above.
    unsafe { cubictcp_cong_avoid(socket, ack, acked) };
    let after = window(socket);
    check!(after >= before);

    // Cubic keeps 717 of 1024 parts of the window after a loss.
    // SAFETY: As above.
    let threshold = unsafe { cubictcp_recalc_ssthresh(socket) };
    check!(threshold == (after * 717 / 1024).max(2));

    // SAFETY: As above.
    unsafe { cubictcp_state(socket, LOSS) };
    Ok(())
}

// A request that a program sends from inside io_uring.

unsafe extern "C" {
    fn bpf_io_uring_get_region(ring: KernelPtr<u8>, region: u32, size: usize) -> *mut u8;
    fn bpf_io_uring_submit_sqes(ring: KernelPtr<u8>, count: u32) -> i32;
}

/// `IOU_REGION_CQ`: positions in both rings, then the results.
const RESULTS: u32 = 1;

/// `IOU_REGION_SQ`: the requests.
const REQUESTS: u32 = 2;

/// Start of the kernel's `io_rings`. The results follow at a multiple of the
/// processor's cache line, which has 64 bytes on most, 128 on PowerPC and 256 on s390x.
#[repr(C)]
struct Rings {
    request_head: u32,
    request_tail: u32,
    result_head: u32,
    result_tail: u32,
    unused: [u32; 12],
    results: [Completion; 13],
}

/// The kernel's `io_uring_cqe`.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Completion {
    label: u64,
    result: i32,
    flags: u32,
}

/// The kernel's `io_uring_sqe`. All zero, it does nothing.
#[repr(C)]
struct Request {
    operation: [u64; 4],
    label: u64,
    unused: [u64; 3],
}

const LABEL: u64 = 0x5253_4c21;

/// The host sets the ring.
#[struct_ops]
static LOOP: io_uring_bpf_ops = io_uring_bpf_ops { loop_step: step };

#[struct_ops(sleepable)]
fn step(_ctx: Context<StructOps>, ring: KernelPtr<u8>, settings: KernelPtr<u8>) -> i32 {
    // SAFETY: This is the ring that Linux passed. It gives a region of at
    // least this size, or null.
    let rings = unsafe {
        bpf_io_uring_get_region(ring, RESULTS, size_of::<Rings>())
            .cast::<Rings>()
            .as_mut()
    };
    let Some(rings) = rings else {
        note(10, line!().into());
        return 1;
    };
    if rings.request_tail != 0 {
        done(11, completed(rings));
        return 1;
    }
    let submitted = submit(ring, rings);
    let failed = submitted.is_err();
    done(10, submitted);

    // SAFETY: Linux lets this function choose for how many results it waits.
    unsafe { settings.store(field!(iou_loop_params.cq_wait_idx: u32), 1) };
    failed.into()
}

#[inline(always)]
fn submit(ring: KernelPtr<u8>, rings: &mut Rings) -> Checked {
    // SAFETY: As above.
    let request = unsafe {
        check!(bpf_io_uring_get_region(ring, REQUESTS, 1 << 28).is_null());
        check!(bpf_io_uring_get_region(ring, 7, 1).is_null());
        bpf_io_uring_get_region(ring, REQUESTS, size_of::<Request>())
            .cast::<Request>()
            .as_mut()
    };
    some!(request).label = LABEL;
    rings.request_tail = 1;

    // SAFETY: As above.
    let count = unsafe { bpf_io_uring_submit_sqes(ring, 1) };
    check!(count == 1);
    Ok(())
}

#[inline(always)]
fn completed(rings: &Rings) -> Checked {
    check!(rings.request_head == 1);
    check!(rings.result_tail == 1);
    let start = field!(io_rings.cqes: [Completion; 0]).offset();
    check!(start >= 64 && start.is_multiple_of(16));
    let index = (start - 64) / 16;
    let result = some!(rings.results.get(index as usize));
    check!(result.label == LABEL);
    check!(result.result == 0);
    Ok(())
}

// Reports of an input device.

unsafe extern "C" {
    fn hid_bpf_get_data(context: KernelPtr<u8>, offset: u32, size: usize) -> *mut u8;
    fn hid_bpf_allocate_context(device: u32) -> *mut c_void;
    fn hid_bpf_release_context(context: *mut c_void);
    fn hid_bpf_hw_request(
        context: *mut c_void,
        data: *mut u8,
        size: usize,
        kind: u32,
        request: u32,
    ) -> i32;
    fn hid_bpf_hw_output_report(context: *mut c_void, data: *mut u8, size: usize) -> i32;
    fn hid_bpf_input_report(context: *mut c_void, kind: u32, data: *mut u8, size: usize) -> i32;
    fn hid_bpf_try_input_report(
        context: KernelPtr<u8>,
        kind: u32,
        data: *mut u8,
        size: usize,
    ) -> i32;
}

/// `HID_INPUT_REPORT`.
const INPUT: u32 = 0;

/// `HID_FEATURE_REPORT`.
const FEATURE: u32 = 2;

/// `HID_REQ_GET_REPORT`.
const GET: u32 = 1;

/// An input device that this program may talk to.
struct Device(NonNull<c_void>);

impl Device {
    #[inline(always)]
    fn open(number: u32) -> Option<Self> {
        // SAFETY: The call takes any number, and returns null for a device
        // that does not exist.
        NonNull::new(unsafe { hid_bpf_allocate_context(number) }).map(Self)
    }
}

impl Drop for Device {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value owns the context.
        unsafe { hid_bpf_release_context(self.0.as_ptr()) }
    }
}

/// Send reports to the device whose number the host passes, and ask it for
/// one. The host plays the device.
#[syscall]
fn talk(ctx: Context<Syscall>) {
    let known = kernel_has!(fn hid_bpf_allocate_context)
        && kernel_has!(fn hid_bpf_release_context)
        && kernel_has!(fn hid_bpf_hw_output_report)
        && kernel_has!(fn hid_bpf_hw_request)
        && kernel_has!(fn hid_bpf_input_report);
    if !known {
        return;
    }
    let [number, _] = ctx.input::<[u32; 2]>();
    done(12, exchange(number));
}

#[inline(always)]
fn exchange(number: u32) -> Checked {
    check!(Device::open(u32::MAX).is_none());
    let device = some!(Device::open(number));
    let context = device.0.as_ptr();

    // The first byte is the number of the report, which this device lacks.
    let mut report = [0u8, 1, 2, 3, 4, 0, 0, 0];
    let data = report.as_mut_ptr();

    // SAFETY: The device is open, and the buffer has the passed size.
    unsafe {
        check!(hid_bpf_hw_output_report(context, data, 5) == 5);
        check!(hid_bpf_hw_request(context, data, 5, FEATURE, GET) == 5);
        check!(hid_bpf_hw_request(context, data, 5, FEATURE, 99) == -22);
    }
    check!(report == [0, 9, 8, 7, 6, 0, 0, 0]);

    // SAFETY: As above.
    let status = unsafe { hid_bpf_input_report(context, INPUT, report.as_mut_ptr(), 4) };
    check!(status == 0);
    Ok(())
}

/// The host sets the number of the device.
#[struct_ops]
static DEVICE: hid_bpf_ops = hid_bpf_ops {
    hid_device_event: event,
};

/// Answer a report of the device with one more, which arrives here too.
#[struct_ops]
fn event(_ctx: Context<StructOps>, device: KernelPtr<u8>, _kind: u32, source: u64) -> i32 {
    if !kernel_has!(fn hid_bpf_get_data) || !kernel_has!(fn hid_bpf_try_input_report) {
        return 0;
    }

    // SAFETY: The function returns this many bytes, or null.
    let data = unsafe { hid_bpf_get_data(device, 0, 4).cast::<[u8; 4]>().as_ref() };
    let Some(data) = data else {
        return 0;
    };
    let data = u32::from_be_bytes(*data);
    let mut report = [5u8, 5, 5, 5];

    // SAFETY: Linux passed the device, and the buffer has this size.
    let status = unsafe { hid_bpf_try_input_report(device, INPUT, report.as_mut_ptr(), 4) };
    let status = u64::from(status.unsigned_abs());
    if source == 0 {
        note(13, data.into());
        note(14, status);
    } else if data == 0x0505_0505 {
        note(15, status);
    } else {
        note(16, data.into());
        note(17, status);
    }
    0
}
