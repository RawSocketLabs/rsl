//! Use every kind of map that a program can declare.

#![no_std]
#![no_main]

use core::ops::ControlFlow;

use rsl_ebpf::Plain;
use rsl_ebpf::maps::Prefix;
use rsl_ebpf::producer::context::{
    BtfTracePoint, CgroupSock, Classifier, Context, Direction, Lsm, RawTracePoint, ReusePort,
    SockOps, SocketLookup, SocketReceive, SocketSend, TcxEgress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    Array, ArrayOfMaps, AttachedStorage, BloomFilter, CgroupStorage, Cgroups, CpuMap, DeviceHash,
    DeviceMap, HashMap, HashOfMaps, InodeStorage, KernelPtr, LruHashMap, LruPerCpuHashMap,
    Otherwise, PerCpuArray, PerCpuAttachedStorage, PerCpuHashMap, PerfCounters, PerfEvents,
    PrefixMap, ProgramTable, Queue, ResizableHashMap, ReusePortSockets, Ring, SocketHash,
    SocketMap, SocketStorage, Stack, TaskStorage, Update, XdpSockets, cgroup_sock_create, cpu, lsm,
    map, raw_tp, sk_lookup, sk_msg, sk_reuseport, sk_skb_verdict, sockops, tc, tcx_egress, tp_btf,
    xdp, xdp_cpumap, xdp_devmap,
};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

/// A value that is not one integer.
#[derive(Clone, Copy, PartialEq, Plain)]
#[repr(C)]
struct Pair {
    left: u32,
    right: u32,
}

const NEW: Pair = Pair { left: 1, right: 2 };

#[map]
static HASH: HashMap<Pair, u64> = HashMap::new(8);

#[map]
static LRU: LruHashMap<u32, u64> = LruHashMap::new(64);

#[map]
static GROWING: ResizableHashMap<u32, u32> = ResizableHashMap::new(8);

#[map]
static SPLIT: PerCpuHashMap<u32, u64> = PerCpuHashMap::new(8);

#[map]
static LRU_SPLIT: LruPerCpuHashMap<u32, u64> = LruPerCpuHashMap::new(64);

/// Only for the host, with values that Linux pads.
#[map]
static THREES: PerCpuHashMap<u32, [u32; 3]> = PerCpuHashMap::new(8);

/// Only for the host, with values so wide that few fit in its buffer.
#[map]
static WIDE: HashMap<u32, [u64; 16384]> = HashMap::new(64);

/// Every keyed map has the same methods. The host put 40 at the last key.
macro_rules! keyed {
    ($map:ident, $first:expr, $second:expr, $host:expr) => {
        check!($map.get(&$first).is_none());
        check!($map.update(&$first, &3, Update::Replace) == Err(-2));
        good!($map.update(&$first, &3, Update::Insert));
        check!($map.update(&$first, &4, Update::Insert) == Err(-17));
        good!($map.update(&$second, &5, Update::Any));
        let slot = some!($map.slot(&$first));
        slot.add(4);
        check!(slot.get() == 7);
        slot.set(8);
        check!(some!($map.get(&$first)) == 8);
        good!($map.delete(&$second));
        check!($map.delete(&$second) == Err(-2));
        check!(some!($map.get(&$host)) == 40);
    };
}

/// Afterwards the first key has 8 and the host's has 40. Linux cannot call
/// functions of a program on every processor, so this is a test of its own.
macro_rules! visited {
    ($map:ident) => {
        let mut sum = 0;
        let count = good!($map.for_each(|_, value| {
            sum += value.get();
            ControlFlow::Continue(())
        }));
        check!(count == 2 && sum == 48);
        let count = good!($map.for_each(|_, _| ControlFlow::Break(())));
        check!(count == 1);
    };
}

/// The host runs the programs of the first group itself.
#[raw_tp(sys_enter)]
fn hashes() {
    done(0, keys());
}

#[inline(always)]
fn keys() -> Checked {
    let other = Pair { left: 2, right: 2 };
    keyed!(HASH, NEW, other, Pair { left: 9, right: 9 });
    keyed!(LRU, 1, 2, 9);
    keyed!(GROWING, 1, 2, 9);
    Ok(())
}

#[raw_tp(sys_enter)]
fn visits() {
    done(36, visit());
}

#[inline(always)]
fn visit() -> Checked {
    visited!(HASH);
    visited!(LRU);
    visited!(GROWING);
    visited!(SPLIT);
    visited!(LRU_SPLIT);
    Ok(())
}

#[raw_tp(sys_enter)]
fn visits_places() {
    done(38, visit_places());
}

#[inline(always)]
fn visit_places() -> Checked {
    let mut sum = 0;
    let count = good!(WORDS.for_each(|index, value| {
        sum += index.cast_signed() * value.get();
        ControlFlow::Continue(())
    }));
    check!(count == 4 && sum == -7);
    Ok(())
}

#[raw_tp(sys_enter)]
fn per_cpu_hashes() {
    done(1, keys_per_cpu());
}

#[inline(always)]
fn keys_per_cpu() -> Checked {
    keyed!(SPLIT, 1, 2, 9);
    keyed!(LRU_SPLIT, 1, 2, 9);
    Ok(())
}

/// Reach the values of the other one of two CPUs.
#[raw_tp(sys_enter)]
fn others() {
    done(37, other());
}

#[inline(always)]
fn other() -> Checked {
    let other = 1 - cpu();
    check!(some!(SPLIT.slot_on(other, &1)).get() == 0);
    some!(SPLIT.slot_on(other, &1)).set(70);
    check!(some!(LRU_SPLIT.slot_on(cpu(), &1)).get() == 8);
    check!(SPLIT.slot_on(other, &3).is_none());
    check!(SPLIT.slot_on(4096, &1).is_none());
    Ok(())
}

#[raw_tp(sys_enter)]
fn others_places() {
    done(39, other_place());
}

#[inline(always)]
fn other_place() -> Checked {
    let other = 1 - cpu();
    check!(some!(TALLY.slot_on(other, &1)).get() == 0);
    some!(TALLY.slot_on(other, &1)).set(60);
    check!(some!(TALLY.get(1)) == 6);
    Ok(())
}

#[map]
static WORDS: Array<i32> = Array::new(4);

#[map]
static PAIRS: Array<Pair> = Array::new(2);

/// Larger than a program's stack.
#[map]
static SCRATCH: PerCpuArray<[u64; 128]> = PerCpuArray::new(1);

#[map]
static TALLY: PerCpuArray<u64> = PerCpuArray::new(2);

#[raw_tp(sys_enter)]
fn arrays() {
    done(2, places());
}

#[inline(always)]
fn places() -> Checked {
    check!(some!(WORDS.get(0)) == -40);
    check!(some!(WORDS.get(3)) == 0);
    check!(WORDS.get(4).is_none());
    good!(WORDS.set(1, &-3));
    some!(WORDS.slot(1)).add(-4);
    good!(PAIRS.set(1, &NEW));
    let slot = some!(PAIRS.slot(1));

    // SAFETY: Only this program uses the map, and it runs once.
    unsafe {
        check!(slot.read() == NEW);
        slot.write(Pair { left: 3, right: 4 });
        check!(some!(PAIRS.lookup(1)) == Pair { left: 3, right: 4 });
        check!(some!(PAIRS.lookup(0)) == Pair { left: 0, right: 0 });
    }

    let scratch = some!(SCRATCH.slot(0)).as_ptr();

    // SAFETY: The place is in bounds and belongs to this CPU.
    unsafe {
        (*scratch)[127] = 9;
        check!((*scratch)[127] == 9);
    }

    some!(TALLY.slot(1)).add(6);
    check!(some!(TALLY.get(1)) == 6);
    Ok(())
}

#[map]
static ORDER: Queue<u32> = Queue::new(3);

#[map]
static PILE: Stack<Pair> = Stack::new(2);

#[map]
static KNOWN: BloomFilter<u64> = BloomFilter::new(100, 5);

#[map]
static ROUTES: PrefixMap<4, u32> = PrefixMap::new(8);

/// Four more bytes than an address, so that the value is aligned.
#[map]
static TRAFFIC: PrefixMap<8, u64> = PrefixMap::new(8);

#[raw_tp(sys_enter)]
fn lines() {
    done(3, line_up());
}

#[inline(always)]
fn line_up() -> Checked {
    // The host pushed 40.
    check!(ORDER.peek() == Ok(Some(40)));
    good!(ORDER.push(&41));
    good!(ORDER.push(&42));
    check!(ORDER.push(&43) == Err(-7));
    good!(ORDER.push_replacing(&43));
    check!(ORDER.pop() == Ok(Some(41)));

    check!(matches!(PILE.pop(), Ok(None)));
    good!(PILE.push(&NEW));
    good!(PILE.push(&Pair { left: 5, right: 6 }));
    let newest = some!(good!(PILE.pop()));
    check!(newest.left == 5 && newest.right == 6);

    check!(KNOWN.contains(&40));
    check!(!KNOWN.contains(&41));
    good!(KNOWN.insert(&41));
    check!(KNOWN.contains(&41));
    Ok(())
}

#[raw_tp(sys_enter)]
fn prefixes() {
    done(4, longest());
}

#[inline(always)]
fn longest() -> Checked {
    // The host knows 10.0.0.0/8 as 40.
    good!(ROUTES.update(&Prefix::new(24, [10, 1, 2, 0]), &24, Update::Insert));
    check!(ROUTES.get(&Prefix::address([10, 1, 2, 3])) == Some(24));
    check!(ROUTES.get(&Prefix::address([10, 9, 2, 3])) == Some(40));
    check!(ROUTES.get(&Prefix::address([11, 1, 2, 3])).is_none());
    check!(ROUTES.update(&Prefix::new(33, [0; 4]), &1, Update::Any) == Err(-22));
    good!(ROUTES.delete(&Prefix::new(24, [10, 1, 2, 0])));
    check!(ROUTES.get(&Prefix::address([10, 1, 2, 3])) == Some(40));

    // The host knows 10.0.0.0/8 as 40.
    let bytes = some!(TRAFFIC.slot(&Prefix::address([10, 1, 2, 3, 0, 0, 0, 0])));
    bytes.add(2);
    check!(
        TRAFFIC
            .get(&Prefix::address([11, 1, 2, 3, 0, 0, 0, 0]))
            .is_none()
    );
    Ok(())
}

/// An event that would not fit on the program's stack.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Large {
    number: u64,
    text: [u8; 1016],
}

#[map]
static SMALL: Ring<u64> = Ring::new(4096);

#[map]
static LARGE: Ring<Large> = Ring::new(4096);

#[raw_tp(sys_enter)]
fn rings() {
    done(5, fill_rings());
}

#[inline(always)]
fn fill_rings() -> Checked {
    check!(SMALL.unread() == 0);
    check!(SMALL.capacity().is_power_of_two() && SMALL.capacity() >= 4096);
    check!(SMALL.send(&1));
    check!(SMALL.send_quietly(&2));
    check!(SMALL.unread() == 32);

    // Room that is not handed over is given back.
    drop(some!(LARGE.reserve()));
    for number in [3, 4] {
        let mut event = some!(LARGE.reserve());
        event.number = number;
        event.text = [number as u8; 1016];
        if number == 3 {
            event.submit();
        } else {
            event.submit_quietly();
        }
    }
    check!(LARGE.reserve().is_none() || LARGE.capacity() > 4096);
    Ok(())
}

#[map]
static WAKES: Ring<u64> = Ring::new(4096);

/// The host sleeps while these run. Each must wake it.
#[raw_tp(sys_enter)]
fn wake_after_discard() {
    drop(WAKES.reserve());
    let sent = WAKES.send(&1);
    done(33, if sent { Ok(()) } else { Err(line!().into()) });
}

#[raw_tp(sys_enter)]
fn wake_after_quiet() {
    let quiet = WAKES.send_quietly(&2);
    let sent = WAKES.send_and_wake(&3);
    done(
        34,
        if quiet && sent {
            Ok(())
        } else {
            Err(line!().into())
        },
    );
}

#[map]
static EVENTS: PerfEvents<Pair> = PerfEvents::new();

#[map]
static CLOCKS: PerfCounters = PerfCounters::new();

#[raw_tp(sys_enter)]
fn emit(ctx: Context<RawTracePoint>) {
    done(6, send_event(&ctx));
}

#[inline(always)]
fn send_event(ctx: &Context<RawTracePoint>) -> Checked {
    check!(EVENTS.send(ctx, &NEW));
    let reading = good!(CLOCKS.read());
    check!(reading.value != 0 && reading.enabled >= reading.running);
    Ok(())
}

/// The host has no reader when this runs.
#[xdp]
fn emit_nowhere(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let sent = EVENTS.send(&ctx, &NEW);
    done(35, if sent { Err(line!().into()) } else { Ok(()) });
    ctx.pass()
}

#[xdp]
fn emit_frame(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let sent = EVENTS.send_with_packet(&ctx, &NEW, 14);
    done(7, if sent { Ok(()) } else { Err(line!().into()) });
    ctx.pass()
}

#[tc]
fn emit_packet(ctx: Context<Classifier>) -> Verdict<Classifier> {
    let sent = EVENTS.send_with_packet(&ctx, &NEW, 20);
    done(8, if sent { Ok(()) } else { Err(line!().into()) });
    ctx.pass()
}

#[map]
static NEXT: ProgramTable = ProgramTable::new(2);

#[tc]
fn leap(ctx: Context<Classifier>) -> Verdict<Classifier> {
    // SAFETY: This is the entry function.
    unsafe { NEXT.jump(&ctx, 0) };

    // The first place is empty, so the program goes on here.
    note(9, 1);

    // SAFETY: As above.
    unsafe { NEXT.jump(&ctx, 1) };
    note(9, 2);
    ctx.pass()
}

#[tc]
fn landed(ctx: Context<Classifier>) -> Verdict<Classifier> {
    note(10, 0);
    ctx.drop()
}

#[map]
static SHARDS: ArrayOfMaps<HashMap<u32, u64>> = ArrayOfMaps::new(2, HashMap::new(4));

#[map]
static NAMED: HashOfMaps<u32, Array<u64>> = HashOfMaps::new(2, Array::new(2));

#[raw_tp(sys_enter)]
fn nested() {
    done(11, inside());
}

#[inline(always)]
fn inside() -> Checked {
    check!(SHARDS.get(0).is_none());
    let shard = some!(SHARDS.get(1));
    check!(shard.get(&5) == Some(40));
    good!(shard.update(&6, &41, Update::Any));
    Ok(())
}

#[raw_tp(sys_enter)]
fn named() {
    done(40, find_named());
}

#[inline(always)]
fn find_named() -> Checked {
    check!(NAMED.get(&1).is_none());
    let named = some!(NAMED.get(&7));
    some!(named.slot(1)).add(3);
    Ok(())
}

#[map]
static THREADS: TaskStorage<u64> = TaskStorage::new();

#[map]
static GROUPS: CgroupStorage<Pair> = CgroupStorage::new();

#[map]
static FILES: InodeStorage<u64> = InodeStorage::new();

#[map]
static SOCKETS: SocketStorage<u64> = SocketStorage::new();

#[raw_tp(sys_enter)]
fn threads() {
    done(12, this_thread());
}

#[inline(always)]
fn this_thread() -> Checked {
    // The host stored 40 for this thread.
    check!(some!(THREADS.current()).get() == 40);
    good!(THREADS.delete_current());
    check!(THREADS.current().is_none());
    some!(THREADS.current_or(&4)).add(1);
    check!(some!(THREADS.current_or(&9)).get() == 5);
    Ok(())
}

#[tp_btf(cgroup_mkdir)]
fn new_group(_: Context<BtfTracePoint>, group: KernelPtr<u8>, _path: KernelPtr<u8>) {
    let made = GROUPS.slot(group).is_none() && GROUPS.slot_or(group, &NEW).is_some();
    done(13, if made { Ok(()) } else { Err(line!().into()) });
}

/// Until Linux 7.3 the hook starts with the parent.
#[lsm(inode_mkdir)]
fn new_directory(
    _: Context<Lsm>,
    parent: KernelPtr<u8>,
    _entry: KernelPtr<u8>,
    _mode: u16,
    previous: i32,
) -> i32 {
    count_directory(parent);
    previous
}

/// From Linux 7.4 the owners that the mount maps come first.
#[lsm(inode_mkdir)]
fn new_mapped_directory(
    _: Context<Lsm>,
    _owners: KernelPtr<u8>,
    parent: KernelPtr<u8>,
    _entry: KernelPtr<u8>,
    _mode: u16,
    previous: i32,
) -> i32 {
    count_directory(parent);
    previous
}

#[inline(always)]
fn count_directory(parent: KernelPtr<u8>) {
    match FILES.slot_or(parent, &0) {
        Some(count) => {
            count.add(1);
            done(14, Ok(()));
        }
        None => done(14, Err(line!().into())),
    }
}

#[map]
static CREATED: AttachedStorage<u64> = AttachedStorage::new();

#[map]
static CREATED_SPLIT: PerCpuAttachedStorage<u64> = PerCpuAttachedStorage::new();

#[cgroup_sock_create]
fn created(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    CREATED.slot().add(1);
    let split = CREATED_SPLIT.slot();
    split.set(split.get() + 2);
    done(15, Ok(()));
    ctx.allow()
}

#[map]
static MEMBERS: Cgroups = Cgroups::new(2);

#[raw_tp(sys_enter)]
fn member() {
    done(16, belongs());
}

#[inline(always)]
fn belongs() -> Checked {
    check!(good!(MEMBERS.contains_current(0)));
    check!(MEMBERS.contains_current(1).is_err());
    Ok(())
}

#[tcx_egress]
fn member_packet(ctx: Context<TcxEgress>) -> Verdict<TcxEgress> {
    if ctx.load(36) == Ok(5001u16.to_be_bytes()) {
        let inside = MEMBERS.contains(&ctx, 0) == Ok(true) && MEMBERS.contains(&ctx, 1).is_err();
        done(17, if inside { Ok(()) } else { Err(line!().into()) });
    }
    ctx.pass()
}

/// Length of the guest's test frame. The kernel sends packets of its own.
const FRAME: u64 = 64;

#[map]
static PORTS: DeviceMap = DeviceMap::new(2);

#[map]
static BY_INTERFACE: DeviceHash = DeviceHash::new(2);

#[map]
static WORKERS: CpuMap = CpuMap::new(2);

#[map]
static RECEIVERS: XdpSockets = XdpSockets::new(2);

macro_rules! passes_on {
    ($($name:ident, $slot:literal, |$ctx:ident| $target:expr;)*) => {$(
        #[xdp]
        fn $name($ctx: Context<Xdp>) -> Verdict<Xdp> {
            if $ctx.packet_len() != FRAME {
                return $ctx.pass();
            }
            note($slot, 0);
            $target
        }
    )*};
}

passes_on! {
    by_index, 18, |ctx| PORTS.redirect(&ctx, 1, Otherwise::Abort);
    by_key, 19, |ctx| BY_INTERFACE.redirect(&ctx, 1000, Otherwise::Abort);
    to_all, 20, |ctx| BY_INTERFACE.broadcast(&ctx);
    to_cpu, 21, |ctx| WORKERS.redirect(&ctx, 1, Otherwise::Abort);
    to_socket, 22, |ctx| RECEIVERS.redirect(&ctx, 0, Otherwise::Abort);
}

/// Nothing is there, so the packet gets the verdict for that.
#[xdp]
fn to_nobody(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let known = PORTS.contains(1) && BY_INTERFACE.contains(1000) && RECEIVERS.contains(0);
    let unknown = PORTS.contains(0) || BY_INTERFACE.contains(1) || RECEIVERS.contains(1);
    done(
        23,
        if known && !unknown {
            Ok(())
        } else {
            Err(line!().into())
        },
    );
    PORTS.redirect(&ctx, 0, Otherwise::Transmit)
}

#[xdp_devmap]
fn departing(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(24, u64::from(ctx.egress_ifindex()));
    ctx.pass()
}

#[xdp_cpumap]
fn moved(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(25, u64::from(cpu()));
    ctx.drop()
}

#[map]
static ENDS: SocketMap = SocketMap::new(2);

#[map]
static KEYED_ENDS: SocketHash<Pair> = SocketHash::new(2);

const fn end(number: u32) -> Pair {
    Pair {
        left: number,
        right: 0,
    }
}

/// Collect both ends of a connection.
#[sockops]
fn join(ctx: Context<SockOps>) {
    match ctx.operation() {
        4 => done(26, enlist(&ctx, 0)),
        5 => done(27, enlist(&ctx, 1)),
        _ => {}
    }
}

#[inline(always)]
fn enlist(ctx: &Context<SockOps>, number: u32) -> Checked {
    check!(ENDS.delete(number).is_err());
    good!(ENDS.insert(ctx, number, Update::Insert));
    good!(ENDS.delete(number));
    good!(ENDS.insert(ctx, number, Update::Any));
    good!(KEYED_ENDS.insert(ctx, &end(number), Update::Insert));
    let socket = some!(ctx.socket());
    let count = some!(SOCKETS.slot_or(&socket, &u64::from(number)));
    count.add(10);
    check!(some!(SOCKETS.slot(&socket)).get() == u64::from(number) + 10);
    Ok(())
}

/// Give five bytes back to their sender.
#[sk_msg]
fn echo(ctx: Context<SocketSend>) -> Verdict<SocketSend> {
    note(28, u64::from(ctx.size()));
    if ctx.size() == 5 {
        ENDS.redirect(&ctx, 0, Direction::Ingress)
    } else if ctx.size() == 7 {
        KEYED_ENDS.redirect(&ctx, &end(0), Direction::Ingress)
    } else {
        ctx.pass()
    }
}

/// Give what the server receives back to the client, over the connection or
/// straight into its queue. The client has this program too.
#[sk_skb_verdict]
fn bounce(ctx: Context<SocketReceive>) -> Verdict<SocketReceive> {
    if ctx.local_port() != 4300 {
        return ctx.pass();
    }
    note(29, u64::from(ctx.packet_len()));
    if ctx.packet_len() == 6 {
        KEYED_ENDS.redirect(&ctx, &end(0), Direction::Ingress)
    } else {
        ENDS.redirect(&ctx, 1, Direction::Egress)
    }
}

#[map]
static SERVERS: SocketMap = SocketMap::new(2);

#[map]
static SHARED: ReusePortSockets = ReusePortSockets::new(2);

/// Let the server in the map answer for port 4000 too.
#[sk_lookup]
fn answer(ctx: Context<SocketLookup>) -> Verdict<SocketLookup> {
    if ctx.local_port() == 4000 {
        done(30, serve(&ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn serve(ctx: &Context<SocketLookup>) -> Checked {
    check!(SERVERS.get(1).is_none());
    let server = some!(SERVERS.get(0));
    good!(ctx.assign(&server));
    Ok(())
}

#[sk_reuseport]
fn choose(ctx: Context<ReusePort>) -> Verdict<ReusePort> {
    let empty = SHARED.select(&ctx, 0).is_err();
    let chosen = SHARED.select(&ctx, 1).is_ok();
    done(
        31,
        if empty && chosen {
            Ok(())
        } else {
            Err(line!().into())
        },
    );
    ctx.pass()
}

#[sk_reuseport]
fn choose_shared(ctx: Context<ReusePort>) -> Verdict<ReusePort> {
    done(32, SERVERS.select(&ctx, 1).map_err(|_| line!().into()));
    ctx.pass()
}
