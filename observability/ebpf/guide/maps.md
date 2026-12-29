# 4. Choose what to store

A counter answers “how many?” A timestamp pair answers “how long?”
The distinction determines what the producer writes and which failures
the host has to detect.

## Select the data path

| Question | Kernel side | Host side | Check before trusting the result |
|---|---|---|---|
| How many calls ran? | `Counters::new(1)` | `PerCpuCounters` and `counter(&calls, 0)` | Sum all possible CPUs after detaching. A failed lookup leaves the total unknown. |
| What happened at each edge? | `Ring::send` twice | `RingMap` and a single `Reader` | Account for both edges and each failed submission. |
| How long did each call take? | `HashMap<u64, u64>` plus one ring event | Decode one duration | Check for failures and entries left in the hash. |
| Which program handles the next event? | Tail-call slot | `ProgramTable` with a verified `ProgramFd` | Check the installed program ID and the fall-through path. |
| Which call paths are hot? | `StackTrace<32>` | [`StackTraces` and a symbol index](profiling.md) | Separate negative helper results from ID zero and keep the map alive until the last lookup. |

The [C fixture](../examples/guest/contracts.bpf.c) and
[host tests](../examples/guest/contracts.rs) demonstrate tail calls.
The [Rust profiler](profiling.md) demonstrates stack maps.

## Find the right map

Each row names the type of the `#[map]` static in the kernel program and the
type that the generated `Observer` or `take` gives the host. The
[test programs](../examples/latency/kernel/src/bin/maps.rs) and their
[host half](../examples/guest/maps.rs) use every row, so you can copy from there.

**Keep state**

| You want | In the program | On the host |
|---|---|---|
| A value for each key | `HashMap<K, V>` | `HashMap<K, V>` |
| The same, and old keys make room | `LruHashMap<K, V>` | `HashMap<K, V>` |
| The same, and memory grows with the entries (Linux 7.2) | `ResizableHashMap<K, V>` | `HashMap<K, V>` |
| A value for each index | `Array<V>` | `Array<V>` |
| A value for each CPU, without contention | `PerCpuArray<V>`, `PerCpuHashMap<K, V>`, `LruPerCpuHashMap<K, V>` | `PerCpuArray<V>`, `PerCpuHashMap<K, V>` |
| The longest matching network prefix | `PrefixMap<N, V>` | `HashMap<Prefix<N>, V>` |
| A value on a socket, inode, thread or cgroup, freed with it | `SocketStorage<T>`, `InodeStorage<T>`, `TaskStorage<T>`, `CgroupStorage<T>` | `Storage<T>` |
| Lists, trees and tables of your own, in shared memory (Linux 6.9) | `Arena<T>` | `Arena<T>` |
| A map chosen while the program runs | `ArrayOfMaps<M>`, `HashOfMaps<K, M>` | `Descriptors<K>` and `Object::inner_map` |

**Pass data on**

| You want | In the program | On the host |
|---|---|---|
| Events in order, across CPUs | `Ring<T>` | `Object::events` |
| The same, each with its own size (Linux 5.19) | `Ring<[u8]>` | `Object::events::<[u8]>` |
| The newest events, read only when you need them (Linux 6.19) | `Ring::overwriting` | `Object::recent` |
| Events together with packet bytes, or before Linux 5.8 | `PerfEvents<T>` | `PerfArray::events` |
| Records from the host to a program (Linux 6.1) | `UserRing<T>`, `UserRing<[u8]>` | `Object::sender` |
| Work items, oldest or newest first | `Queue<T>`, `Stack<T>` | `Queue<T>` |
| A quick “never seen” | `BloomFilter<T>` | `BloomFilter<T>` |

**Choose a target**

| You want | In the program | On the host |
|---|---|---|
| Continue in another program | `ProgramTable` | `ProgramTable` |
| Send a frame to an interface, a CPU or an `AF_XDP` socket | `DeviceMap`, `DeviceHash`, `CpuMap`, `XdpSockets` | `DeviceMap`, `CpuMap`, `Descriptors<u32>` |
| Move data between sockets | `SocketMap`, `SocketHash<K>` | `Descriptors<K>` |
| Pick the socket that receives a packet or connection | `SocketMap`, `ReusePortSockets` | `Descriptors<u32>` |
| Ask whether a thread or packet belongs to a cgroup | `Cgroups` | `Descriptors<u32>` |
| Read a hardware or software counter | `PerfCounters` | `PerfArray::count` |

An object records only the widths of keys and values. The generated bindings
therefore return byte arrays, such as `HashMap<[u8; 4], [u8; 8]>`. Call
`typed()` to name your types. It compares the widths again.
A per-CPU array with values of eight bytes comes back as `PerCpuCounters`,
which can add up the CPUs. Call `typed::<u64>()` there to set values.
On Linux 7.0 or later, `get_on` and `set_on` use the value of one CPU, and
`fill` stores the same value for all of them.

`Prepared::map_numa_node` puts a map into the memory of one NUMA node, and
`Prepared::map_hardware` into [a network card](packets.md#run-in-the-network-card).

```rust,no_run
# #[cfg(feature = "loader")]
# fn read(map: rsl_ebpf::loader::HashMap<[u8; 4], [u8; 8]>) -> std::io::Result<()> {
let bytes_sent = map.typed::<u32, u64>()?;
for entry in bytes_sent.entries() {
    let (process, bytes) = entry?;
    println!("{process} sent {bytes} bytes");
}
# Ok(())
# }
```

## Handle many entries at once

These need one system call for many entries, and Linux 5.6 or later. Prefix
maps, and arrays with a value for each CPU, need 5.13. Maps with a value for
each CPU have the same methods, with a `Vec` of values.

| You want | Method |
|---|---|
| Read a hash or prefix map | `entries()` |
| Read a hash map and empty it, for example once a second | `drain()` |
| Insert or replace entries | `update_many(&[(key, value)])` |
| Remove keys | `delete_many(&[key])` |
| Read or replace a whole array | `get_all()`, `set_all(&values)` |

A program can count into the map while `drain` runs, and starts new entries
there. An `add` to an entry that is just being removed can be lost, or land in
another key's new entry, so do not use it where every single count matters. A
`ResizableHashMap` can also give an entry twice while it changes its size. A `for` loop over it that ends
early loses the entries that were already fetched. If `update_many` or
`delete_many` stops, `BatchError::done` tells how many entries it handled.

## Change a value in place

`get` copies a value. `slot` borrows the entry itself, so a program can add to
it without a second lookup.

```text
#[map]
static SENT: HashMap<u32, u64> = HashMap::new(1024);

if let Some(sent) = SENT.slot(&process) {
    sent.add(bytes);          // atomic on every CPU
} else {
    let _ = SENT.update(&process, &bytes, Update::Insert);
}
```

`Slot` has `get`, `set` and `add` for 32-bit and 64-bit integers. For a larger
value `read` and `write` are `unsafe`, because another CPU can change the
entry halfway through. A `TaskStorage` slot of the current thread, or an entry
of a per-CPU map, is the usual way to avoid that.

See [map operations](../DESIGN.md#host-operations) for exact access rules.

## Run code later

Put a `Timer` into the value, and the entry can act on its own. `parts` splits
an entry into one `Slot` for each member. This program forgets a session after
five quiet seconds:

```text
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Session { packets: u64, idle: Timer }

#[map]
static SESSIONS: HashMap<u32, Session> = HashMap::new(1024);

let session = SESSIONS.slot(&id)?.parts();
session.packets.add(1);
session.idle.prepare(&SESSIONS, |sessions, id, _session| {
    let _ = sessions.delete(&id);
}).ok()?;
session.idle.start(5_000_000_000).ok()?;     // again on every packet
```

| Member | Its closure runs | Needs Linux |
|---|---|---|
| `Timer`, also `Timer<Boottime>` and `Timer<Realtime>` | At a time you choose. It cannot sleep | 5.15 |
| `Work` | Soon, in a kernel thread. It can sleep | 6.10 |
| `TaskWork` | In a thread you choose, before it returns to user space. It can sleep | 6.18 |
| `RcuCallback`, only in an `Array` | Once all programs that run now are done with what they read. It cannot sleep | 7.4 |

- The closure gets the map, the key and the entry. It cannot use variables
  from around it, so leave what it needs in the entry.
- `update` stops the timer of the entry, from a program or from the host, even
  if only a counter is new. Change single members through `parts` instead.
- `RcuCallback` helps to reuse memory. Take an entry out of sight, then
  `retired.call(&ENTRIES, …)` and clear it in the closure. If programs that can
  sleep read the entry too, use `call_after_sleepers`. A call that you asked for
  always comes. Without a handle of the host, Linux refuses new ones.
- The first three stop when the host drops its last handle to the map. Pin the map
  if the program outlives its loader. A map inside another one needs a handle
  or a pin of its own, since the outer map does not count.
- The entry can be deleted and reused by another key while the closure waits
  to run. Check what you find there before you act on it.

## Change values together

A lock in the value guards the members around it:

```text
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Total { lock: SpinLock, packets: u32, bytes: u64 }

let total = TOTALS.slot(0)?.parts();
total.lock.with(|| {
    total.packets.set(total.packets.get() + 1);
    total.bytes.set(total.bytes.get() + length);
});
```

The host and the program replace a whole value under the same lock with
`update_locked`, or `set_locked` for an array. The host reads one with
`get_locked`, and removes one with `take_locked`. `replace_locked` changes only a
key that exists. For many entries there are `entries().locked()` and
`update_many_locked`, or `get_all_locked` and `set_all_locked` for an array.
Nothing forces a program to take the lock, so a member changed outside `with` is
not guarded.

`SpinLock` allows no helper calls inside `with`. Kprobes, tracepoints and perf
event programs cannot use a map that has one. `ResilientLock` works there too,
and returns an error instead of waiting forever, but the host cannot take it.
For a lock around a program's own data use an `Array` with one entry.

The [test programs](../examples/latency/kernel/src/bin/timers.rs) use every one
of these. Run them with
`uv run --no-project python observability/ebpf/guest.py --timers`.

## Keep what you allocate

A program can allocate a struct of its own and put it into a list or a tree in
a map. This one queues jobs, and another program takes them out:

```text
#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Job { cost: u64, node: ListNode }

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Backlog { waiting: u32, lock: SpinLock, jobs: List<Job> }

let backlog = BACKLOG.slot(0)?.parts();
let job = Owned::new(&Job { cost: 5, ..Job::default() })?;
backlog.lock.with(|| backlog.jobs.push_back(job)).ok()?;

let next = backlog.lock.with(|| backlog.jobs.pop_front())?;
let cost = next.parts().cost.get();          // `next` is freed at the end
```

| Member | What it is for | Needs Linux |
|---|---|---|
| `List<T>`, with a `ListNode` in `T` | First in, first out, or a stack | 6.6 |
| `Tree<T>`, with a `TreeNode` in `T` | The smallest first, in an order you define | 6.6 |
| `RefCount` in `T` | One object in several lists and trees. `share` gives you one more owner | 6.6 |
| `Kept<Owned<T>>` | One object that you swap in and out | 6.4 |
| `Kept<PerCpu<T>>` | The same, with one `T` for each CPU | 6.7 |
| `Kept<Task>`, `Kept<Cgroup>` | A task or cgroup that stays valid while you keep it | 6.4 |
| `Untracked<Task>` | Only a note of where it was. It can be gone | 6.4 |
| `UserPage<T>` in a `TaskStorage` | Memory of your process that the program uses directly | 6.13 |

A pointer changes owners in one step, and you look at it inside `rcu`:

```text
drop(watched.task.replace(Task::from_pid(pid)?));   // the old one is released
let pid = rcu(|| Some(watched.task.load()?.load(field!(task_struct.pid: i32))));
```

- A list or tree works only while you hold the `SpinLock` in the same value. Return
  an object from the closure of `with` before you drop it, because Linux
  refuses to free memory under a lock.
- What `load`, `front` or `first` shows you is valid inside that closure. Copy
  the numbers you need, and do not return the entry itself.
- Bound a loop that empties a list, for example with `each(0..64, …)`. Linux
  refuses `while let Some(job) = …`, since it cannot tell that the list ends.
- Empty an entry before you delete it. A `HashMap` uses the memory again, and
  the next entry starts with the objects and pointers that are left.
- The memory of `PerCpu::new` can hold old data. Put it into a map, `load` it
  and call `fill` first.
- Types cannot own each other in a circle, or in a chain of more than eight.
  Linux refuses the object file.
- The host sees zeros in the place of all of these. If you pin such a map, only
  the same object file can use it again.

The host shares its memory with `Storage::share`, which is `unsafe` because the
program can write to it at any time. Use a static or a mapping that stays. See the
[test programs](../examples/latency/kernel/src/bin/objects.rs) for every
operation, and run them with
`uv run --no-project python observability/ebpf/guest.py --objects`.

## Handle sizes that vary

The verifier has to know the size of every ordinary access, and the stack has
only 512 bytes. A view avoids both limits. Linux checks each access to it when
it happens, and a wrong one gives an error. This program sends the payload of
every packet, whatever its size:

```text
#[map]
static PAYLOADS: Ring<[u8]> = Ring::new(1 << 18);

#[map]
static LOST: Counters = Counters::new(1);

#[tc]
fn copy(ctx: Context<Classifier>) -> Verdict<Classifier> {
    // Ethernet, IPv4 without options and UDP take 42 bytes.
    let sent = ctx.bytes(|packet| {
        let len = packet.len().saturating_sub(42);
        PAYLOADS.send_with(4 + len as u32, |event| {
            event.write(0, &ctx.ifindex())?;
            event.copy_from(4, packet, 42..42 + len)
        })
    });
    if sent.is_err() {
        let _ = LOST.increment(0);
    }
    ctx.pass()
}
```

`event` is a [`Bytes`](../src/producer/bytes.rs). These give you one:

| View | From |
|---|---|
| An event in a ring | `Ring::send_with` |
| A packet, also one in several pieces | `ctx.bytes(…)` for `SkBuff` and `XdpFrame`, `Bytes::of_packet` |
| The value of a map | `Slot::bytes` |
| A file (Linux 6.19) | `Bytes::of_file` |

- `read` and `write` take any offset. `copy_from` copies between two views
  without the stack (Linux 6.15), and `part` narrows one (6.5, and 7.1 for an
  event). A packet cannot be copied to itself.
- After a program resizes a packet, get a new view of it.
- If the closure returns an error, `send_with` drops the event.
- The room in a ring holds bytes of old events. Write all of it.
- The size of an event is fixed when you ask for the room.
- A view of a file cannot be narrowed, and has no length. Read until an error.
- To give a view to a kernel function, declare the function as in
  [Call a kernel function](kernel.md#call-a-kernel-function) and pass
  `bytes.as_ptr()`. The
  [test programs](../examples/latency/kernel/src/bin/dynptrs.rs) encrypt a
  packet that way.

## Keep the newest events

A full `Ring` refuses new events until the host has read old ones. A ring made
with `Ring::overwriting` drops the oldest instead, like a flight recorder. The
program writes all the time, and the host looks only after something went
wrong. This needs Linux 6.19.

```text
#[map]
static STEPS: Ring<Step> = Ring::overwriting(1 << 20);
```

`send` and the other methods stay the same. On the host, ask for `recent`
instead of `events`:

```rust,no_run
# #[derive(Clone, Copy, Debug, rsl_ebpf::Plain)]
# #[repr(C)]
# struct Step { thread: u64, line: u64 }
# #[cfg(feature = "loader")]
# fn explain(object: &mut rsl_ebpf::loader::Object) -> Result<(), Box<dyn std::error::Error>> {
let mut steps = object.recent::<Step>("STEPS")?;
// … wait for a failure, and stop the program by dropping its link …
while let Some(step) = steps.read()? {
    println!("{step:?}");
}
println!("{} older bytes are gone", steps.missed());
# Ok(())
# }
```

- Stop the program before you read everything. Otherwise it adds events while
  the loop runs, and the loop may have no end.
- `read` copies each event, since the program does not wait for the host.
- `missed` counts bytes and not events, because Linux keeps no number of the
  events that it dropped.
- Several readers can follow one ring, also through a pin. Each gets every
  event that it is in time for. A new one starts where the last `read` of any
  reader ended.
- `wait` can sleep through an event once another reader calls `read`. With
  several readers, use a short timeout and read after it in any case.
- On Arm and other machines that reorder writes, an event that is overwritten
  at the moment of the copy could come out damaged, and so could a few after
  it. On x86 this cannot happen.

## Send records to a program

A `UserRing` goes the other way: the host writes, and a program takes the
records out in order. No system call is needed for each one.

```text
#[map]
static LIMITS: UserRing<Limit> = UserRing::new(1 << 16);

#[syscall]
fn update() {
    let _ = LIMITS.receive(|limit| {
        let _ = WATCHED.update(&limit.process, &limit.bytes, Update::Any);
        ControlFlow::Continue(())
    });
}
```

```rust,no_run
# #[derive(Clone, Copy, rsl_ebpf::Plain)]
# #[repr(C)]
# struct Limit { process: u64, bytes: u64 }
# #[cfg(feature = "loader")]
# fn send(object: &mut rsl_ebpf::loader::Object, limits: &[Limit]) -> Result<(), Box<dyn std::error::Error>> {
let mut sender = object.sender::<Limit>("LIMITS")?;
let update = object.program_mut("update").ok_or("missing program")?;
update.load()?;
for limit in limits {
    while !sender.send(limit)? {
        update.fd()?.run(&mut [])?; // full, so let the program catch up
    }
}
update.fd()?.run(&mut [])?;
# Ok(())
# }
```

- Linux does not run a program because a record arrived. Run a `syscall`
  program as above, or call `receive` in one that runs often anyway. Then
  `sender.wait(timeout)` sleeps until there is room for the next record.
- `send` returns false while there is no room. `reserve` on a `Sender<[u8]>`
  gives room to fill in place, which `commit` hands over.
- Linux does not compare the two types. A record too short for the program's
  type is skipped, and still counted in the result of `receive`.
- `Break` ends the call. The rest stays in the ring for the next one.
- There is one writer on the host, and one `receive` at a time. A second one gets
  `-EBUSY`.

## Share memory with pointers

An `Arena` is memory without keys that programs and the host use at the same
time. A `T` is at its start. The rest is yours to divide, and an `ArenaPtr`
means the same place on both sides. So one side can build a list or a tree and
the other can follow it, without a system call.

```text
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Root { first: ArenaPtr<Node>, count: u64 }

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Node { next: ArenaPtr<Node>, value: u64 }

#[map]
static HEAP: Arena<Root> = Arena::new(1024); // pages

fn push(value: u64) -> Option<()> {
    let node = HEAP.allocate_pages::<Node>(1)?;
    let place = HEAP.slot(node)?.parts();
    let first = HEAP.root().parts().first;
    let before = first.get();
    place.value.set(value);
    place.next.set(before);
    first.compare_exchange(before, node).ok().map(drop)
}
```

```rust,no_run
# use rsl_ebpf::{ArenaPtr, Plain};
# #[derive(Clone, Copy, Plain)]
# #[repr(C)]
# struct Root { first: ArenaPtr<Node>, count: u64 }
# #[derive(Clone, Copy, Plain)]
# #[repr(C)]
# struct Node { next: ArenaPtr<Node>, value: u64 }
# #[cfg(feature = "loader")]
# fn print(object: &mut rsl_ebpf::loader::Object) -> Result<(), Box<dyn std::error::Error>> {
let heap: rsl_ebpf::loader::Arena<Root> = rsl_ebpf::loader::take(object, "HEAP")?;
let mut at = heap.root().first;
while let Some(node) = heap.get(at) {
    println!("{}", node.value);
    at = node.next;
}
# Ok(())
# }
```

- Linux gives out whole pages. This example uses one for each node to stay
  short. Take one page and step through it with `ArenaPtr::add` instead. The
  [test programs](../examples/latency/kernel/src/bin/arenas.rs) do that, and
  follow a list that the host has made.
- An `ArenaPtr` is a number. `slot` and the host's `get` check it, so a wrong
  one gives `None`, zeros or other data in the arena, never a crash of the
  kernel. The host can crash itself, see `loader::Arena`.
- Both sides change values at the same time. `swap`, `fetch_add` and
  `compare_exchange` work in one step. Write a value first and then publish its
  pointer with one of them.
- To follow a list in a program, use `each(0..1000, …)` and stop at the first
  `None`. The verifier refuses a loop without an end.
- `free_pages` takes the memory away from everybody. What still points there
  reads zeros, or what the next owner writes.
- A program can use one arena. Only a `sleepable` or `syscall` program can
  allocate before Linux 7.0.
- Timers, locks and [lists of Linux](#keep-what-you-allocate) cannot be in an
  arena.
- The arena of a C program works as well, with
  [its global variables](objects.md#load-an-object-of-a-c-compiler) as `T`.

## Read a counter

Suppose an event runs once on CPU 0 and twice on CPU 1. Even if Linux
allows your reader to run only on CPU 0, the total is three. Use
`counter(&calls, 0)?` for that total. To see how the work is distributed,
allocate a slice once and pass it to `read` for every sample.

```rust,no_run
# #[cfg(feature = "loader")]
# fn sample(calls: &rsl_ebpf::loader::PerCpuCounters) -> std::io::Result<()> {
let mut values = vec![0; calls.cpus().len()];
calls.read(0, &mut values)?;
for (&cpu, &count) in calls.cpus().iter().zip(&values) {
    println!("CPU {cpu} observed {count} calls");
}
let total = rsl_ebpf::counters::total(values);
println!("total {total}");
# Ok(())
# }
```

`cpus()` lists **possible** CPUs in ascending ID order, including offline
ones. For IDs 0 and 3, `values[1]` belongs to CPU 3. To read just that CPU
use `calls.get(0, 3)?`. Both totals saturate at `u64::MAX`. A sample taken
while producers run can span several instants. To reconcile an exact test
count, stop the workload and detach first. Discard a failed sample.

The `loader` feature includes both Linux lookup paths. Linux 6.19 can
copy all slots into one buffer. Newer kernels can also select a single
CPU. If a sandbox blocks the CPU mask size check, the reader can use
only the single-CPU operation. See [how RSL sizes the buffer](../DESIGN.md#per-cpu-lookups).

## Watch one call travel through the ring

Install the [guest prerequisites](../README.md#run-the-example), then run both producers.

```sh
uv run --no-project python observability/ebpf/guest.py --observer-only
```

Two applications observe the same workload, one at a time.

| | `paired=0` · host pairing | `paired=1` · kernel pairing |
|---|---|---|
| Entry | Emit timestamp and phase 0 | Insert timestamp under the thread ID |
| Exit | Emit timestamp and phase 1 | Look up and delete the start, emit elapsed time |
| Expected submissions for 10,000 calls | 20,000 | 10,000 |
| Ring space per completed call | 2 × (8 header + 16 payload) = 48 bytes | 8 header + 8 payload = 16 bytes |
| Source | [Two edges](../examples/latency/kernel/src/main.rs) | [One duration](../examples/latency/kernel/src/bin/paired.rs) |

Both should report `dropped=0`. The [recorded trials](../benches/README.md#guest-results)
found host pairing cheaper per observed call on this workload. The kernel
variant spent less ring space and performed more map operations. Measure
both again before changing the pairing point for a different workload.

## Agree on the bytes

The edge producer sends two initialized, native-endian `u64` words.
The first is a monotonic timestamp in nanoseconds. The second is a phase.
Here is a complete host-side test with the `linux` feature.

```rust
use rsl_ebpf::testing;
use std::io;

fn edge(bytes: &[u8]) -> io::Result<(u64, u64)> {
    let (time, rest) = bytes.split_first_chunk::<8>()
        .ok_or_else(|| io::Error::other("missing timestamp"))?;
    let phase = rest.try_into().map_err(|_| io::Error::other("invalid phase width"))?;
    Ok((u64::from_ne_bytes(*time), u64::from_ne_bytes(phase)))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut tx, mut rx) = testing::ring(64 * 1024)?;
    for (time, phase) in [(100_u64, 0_u64), (112, 1)] {
        tx.push(&[time.to_ne_bytes(), phase.to_ne_bytes()].concat())?;
    }

    for expected in [(100, 0), (112, 1)] {
        let record = rx.read()?.ok_or("missing edge")?;
        assert_eq!(edge(record.data())?, expected);
        record.consume();
    }
    assert!(edge(&[0; 15]).is_err());
    assert!(edge(&[0; 17]).is_err());
    rx.publish();
    Ok(())
}
```

In an application `loader::Events` does this
[decoding and acknowledgment](bindings.md#read-events-as-values) for a
`Plain` struct. The interval here is 12 ns. The [complete report](../examples/latency/report.rs)
also rejects reversed phases, backwards time, missing pairs, extra records
and mismatched producer counters. The simple phase protocol assumes one
thread and non-nested calls. For multiple threads include a correlation key
in each event. For nested calls a thread ID alone cannot identify a pair.

For long-lived formats, define field widths, byte order and a version.
Avoid exposing Rust struct padding. The [ring header](../src/ring.rs)
belongs to the transport and is excluded from `record.data()`.

## Know what could be missing

- **Before the producer runs.** A disabled filter or a missed probe never
  reaches `Ring::send`. Keep an independent expected count in tests.
  Treat unavailable coverage counters as unknown.
- **Inside the producer.** A hash update or ring submission can fail.
  Record failures separately. A per-CPU increment is a load and store
  in these examples. Use it only where nested updates cannot be lost.
- **Inside the reader.** A busy record stops the walk. A discarded record
  advances the local cursor without delivering a payload. Publish a
  completed prefix even when it contains only discarded records.
- **At the destination.** A failed write before publication permits replay.
  A crash after storage and before publication can duplicate work. Use
  an idempotent destination or retain the identity of committed events.

A live `RingMap::reader` is unsafe because the caller must guarantee there
is exactly one consumer across descriptors, processes and pins. The
[fixture](../src/testing.rs) creates its own ring and hands you that
consumer directly. See [read and recover](../README.md#read-and-recover)
for fixed batches, shutdown and rollback.

[Previous · Hooks](hooks.md) · [Next · Objects](objects.md) · [Glossary](terms.md)
