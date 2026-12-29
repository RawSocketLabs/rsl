//! List kernel objects with the iterators that no other object has, and hand a
//! packet to another network namespace.
//!
//! Every iterator writes one number for each object, or two, and the host
//! compares them with another source.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, Iterator, TcxIngress, Verdict};
use rsl_ebpf::producer::maps::Slot;
use rsl_ebpf::producer::{
    Global, HashMap, KernelPtr, Long, PerCpuHashMap, SocketMap, SocketStorage, field, global, iter,
    map, tcx_ingress,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

type Object = KernelPtr<u8>;

/// One end of the pair whose other end is in another network namespace.
#[global]
static NEAR: Global<u32> = Global::new(0);

#[map]
static NUMBERS: HashMap<u32, u64> = HashMap::new(4);

/// Values of the first two CPUs.
#[map]
static SHARES: PerCpuHashMap<u32, u64> = PerCpuHashMap::new(1);

#[map]
static OWNED: SocketStorage<u64> = SocketStorage::new();

#[map]
static ENDS: SocketMap = SocketMap::new(4);

#[iter(bpf_map)]
fn tables(ctx: Context<Iterator>, map: Object) {
    if map.address() != 0 {
        let _ = ctx.write(&u64::from(map.load(field!(bpf_map.id: u32))));
    }
}

#[iter(bpf_prog)]
fn programs(ctx: Context<Iterator>, program: Object) {
    if program.address() != 0 {
        let more = program.load(field!(bpf_prog.aux: Object));
        let _ = ctx.write(&u64::from(more.load(field!(bpf_prog_aux.id: u32))));
    }
}

#[iter(bpf_link)]
fn links(ctx: Context<Iterator>, link: Object) {
    if link.address() != 0 {
        let _ = ctx.write(&u64::from(link.load(field!(bpf_link.id: u32))));
    }
}

/// Write the elements of a map, and double each value in place.
#[iter(bpf_map_elem)]
fn elements(
    ctx: Context<Iterator>,
    _map: Object,
    key: Option<Slot<u32>>,
    value: Option<Slot<u64>>,
) {
    if let (Some(key), Some(value)) = (key, value) {
        let number = value.get();
        if ctx.write(&[u64::from(key.get()), number]).is_ok() {
            value.set(number * 2);
        }
    }
}

/// The value of a map with one for each CPU has all of them, one after another.
#[iter(bpf_map_elem)]
fn shares(
    ctx: Context<Iterator>,
    _map: Object,
    _key: Option<Slot<u32>>,
    values: Option<Slot<[u64; 2]>>,
) {
    if let Some(values) = values
        && let (Some(first), Some(second)) = (values.at(0), values.at(1))
    {
        let _ = ctx.write(&[first.get(), second.get()]);
    }
}

/// Reads more than the values of the map have.
#[iter(bpf_map_elem)]
fn beyond(
    _: Context<Iterator>,
    _map: Object,
    _key: Option<Slot<u32>>,
    value: Option<Slot<[u64; 2]>>,
) {
    if let Some(value) = value.and_then(|value| value.at(1)) {
        note(1, value.get());
    }
}

/// Values that belong to sockets, with the port of each.
#[iter(bpf_sk_storage_map)]
fn owned(ctx: Context<Iterator>, _map: Object, socket: Object, value: Option<Slot<u64>>) {
    if let Some(value) = value
        && socket.address() != 0
    {
        let port = socket.load(field!(sock.__sk_common.skc_num: u16));
        let _ = ctx.write(&[u64::from(port), value.get()]);
        value.add(1);
    }
}

/// The places of a socket map, with the port of each.
#[iter(sockmap)]
fn ends(ctx: Context<Iterator>, _map: Object, key: Option<Slot<u32>>, socket: Object) {
    if let Some(key) = key
        && socket.address() != 0
    {
        let port = socket.load(field!(sock.__sk_common.skc_num: u16));
        let _ = ctx.write(&[u64::from(key.get()), u64::from(port)]);
    }
}

#[iter(cgroup)]
fn groups(ctx: Context<Iterator>, group: Object) {
    if group.address() != 0 {
        let node = group.load(field!(cgroup.kn: Object));
        let _ = ctx.write(&node.load(field!(kernfs_node.id: u64)));
    }
}

/// Start and end of each area of memory.
#[iter(task_vma)]
fn areas(ctx: Context<Iterator>, _task: Object, area: Object) {
    if area.address() != 0 {
        let start = area.load(field!(vm_area_struct.vm_start: Long)).get();
        let _ = ctx.write(&[start, area.load(field!(vm_area_struct.vm_end: Long)).get()]);
    }
}

#[iter(dmabuf)]
fn buffers(ctx: Context<Iterator>, buffer: Object) {
    if buffer.address() != 0 {
        let _ = ctx.write(&buffer.load(field!(dma_buf.size: Long)).get());
    }
}

/// The length of the prefix and the metric of each route.
#[iter(ipv6_route)]
fn routes(ctx: Context<Iterator>, route: Object) {
    if route.address() != 0 {
        let prefix = route.load(field!(fib6_info.fib6_dst.plen: i32));
        let metric = route.load(field!(fib6_info.fib6_metric: u32));
        let _ = ctx.write(&[u64::from(prefix.unsigned_abs()), u64::from(metric)]);
    }
}

/// The size of the objects in each cache of the kernel's allocator.
#[iter(kmem_cache)]
fn caches(ctx: Context<Iterator>, cache: Object) {
    if cache.address() != 0 {
        let _ = ctx.write(&u64::from(cache.load(field!(kmem_cache.size: u32))));
    }
}

#[iter(ksym)]
fn symbols(ctx: Context<Iterator>, symbol: Object) {
    if symbol.address() != 0 {
        let _ = ctx.write(&symbol.load(field!(kallsym_iter.value: Long)).get());
    }
}

#[iter(netlink)]
fn sockets(ctx: Context<Iterator>, socket: Object) {
    if socket.address() != 0 {
        let _ = ctx.write(&u64::from(socket.load(field!(netlink_sock.portid: u32))));
    }
}

/// Is this the packet of the test? Linux sends some of its own when an
/// interface starts.
fn ours(ctx: Context<TcxIngress>) -> bool {
    // The headers of Ethernet, IPv4 and UDP take 42 bytes.
    ctx.load::<[u8; 8]>(42) == Ok(*b"rsl obse")
}

/// Hand each packet to the other end of the pair, in its own namespace.
#[tcx_ingress]
fn across(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if !ours(ctx) {
        return ctx.pass();
    }
    note(2, 0);
    ctx.redirect_peer(NEAR.get())
}

/// Runs in the other namespace.
#[tcx_ingress]
fn arrived(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if !ours(ctx) {
        return ctx.pass();
    }
    note(3, 0);
    ctx.drop()
}
