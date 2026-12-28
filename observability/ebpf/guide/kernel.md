# Use the kernel's own code and data

Linux offers programs more than its numbered helpers. A program can read the
kernel's structures, call functions that Linux marks for BPF, and look at its
per-CPU variables. None of these are a stable interface. A member can move in
the next release and a function can disappear.

So the program names what it wants, and the host looks the names up in the
type information of the kernel that will run it. Mistakes show up when you
bind the object, before Linux sees it.

The [complete example](../examples/latency/kernel/src/bin/kernel.rs) uses
everything on this page. Run it in a virtual machine.

```sh
uv run --no-project python observability/ebpf/guest.py --kernel-api
```

## Read a structure

`field!` names a member and gives its Rust type.

```text
use rsl_ebpf::Text;
use rsl_ebpf::producer::{KernelPtr, field, tp_btf};
use rsl_ebpf::producer::context::{BtfTracePoint, Context};

#[tp_btf(sched_process_fork)]
fn forked(_ctx: Context<BtfTracePoint>, _parent: KernelPtr<u8>, child: KernelPtr<u8>) {
    let pid = child.load(field!(task_struct.pid: i32));
    let name = child.get(field!(task_struct.comm: Text<16>));
    let id = child.load(field!(task_struct.thread_pid: KernelPtr<u8>));
    let number = id.get(field!(pid.numbers[0].nr: i32));
}
```

A path goes through nested structures and arrays. At a pointer it ends, and
the next read starts from there, as `id` shows.

| Read with | When | A bad address |
|---|---|---|
| `load` | Linux knows what the pointer points to: a parameter of `tp_btf`, `fentry` or an LSM hook, `task()`, or a pointer loaded from one of those | Reads as zero |
| `get` | Any address, and members of any `Plain` type such as `Text` | Returns an error |

If the verifier refuses a `load`, use `get`.

The Rust type has to have the size of the member. Nothing compares the kind,
so `u32` for a signed `pid` binds and shows a wrong number for a negative one.
Bit fields have no address and cannot be read this way.

`kernel_size!(task_struct)` gives a size. `kernel_enum!(pid_type::PIDTYPE_TGID)`
gives the value that a name has in this kernel. `kernel_type!(task_struct)`
gives the number of a type, which functions such as `bpf_rdonly_cast` take.

## Call a kernel function

A few functions have a safe form.

| Use | For |
|---|---|
| `Task::from_pid`, `Task::hold` | A task that stays valid until you drop it |
| `each(0..n, \|i\| …)` | A loop whose length the verifier need not know, from Linux 6.4. Give a counter in it an upper bound, or the verifier follows each value |
| `catch(\|\| …)` | A way out of deep calls with `unwind`, where a `Result` would pass through many levels. From Linux 7.4, on x86-64 and arm64 |
| `rcu(\|\| …)` | Reads in a `sleepable` program of what RCU protects |

Declare any other one yourself and call it.

```text
unsafe extern "C" {
    fn bpf_get_task_exe_file(task: *mut u8) -> *mut u8;
    fn bpf_put_file(file: *mut u8);
}
```

The name alone connects it, so compare the types with the kernel's
declaration. Binding accepts any function that the kernel has, even a
`memcpy` that you did not mean to need. Linux decides which kinds of programs may call a function, and
insists that you give back what the function hands out.

## Hand functions to the kernel

Some parts of Linux work through a structure of functions, for example a TCP
congestion algorithm, a CPU scheduler or a packet queue. Write the functions
and fill in the structure with `#[struct_ops]`.

```text
use rsl_ebpf::producer::{KernelPtr, field, struct_ops};
use rsl_ebpf::producer::context::{Context, StructOps};

#[struct_ops]
static STEADY: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: avoid,
    name: "steady",
};

#[struct_ops]
fn threshold(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    (socket.load(field!(tcp_sock.snd_cwnd: u32)) / 2).max(2)
}
```

The names on the left are the kernel's. A member is a function, a number or
text, and those you leave out stay zero. The parameters after the context come
in the order of the kernel's prototype. A function that may sleep has
`#[struct_ops(sleepable)]`. Structures of one kind can share a function for the
same member. For any other place, write a second function.

Some structures let their functions change the kernel's memory. The compiler
cannot check which members, so `KernelPtr::store` is `unsafe`.

A generated `Observer` attaches the structure with everything else and
needs the kernel's types as its `btf` target. Without one, prepare the
structure and attach it.

```rust,no_run
# fn register(object: &mut rsl_ebpf::loader::Object) -> Result<(), Box<dyn std::error::Error>> {
use rsl_ebpf::btf::Btf;

let kernel = std::fs::read("/sys/kernel/btf/vmlinux")?;
let algorithm = object.struct_ops("STEADY", &Btf::parse(&kernel)?)?;
let link = algorithm.attach()?;
# Ok(()) }
# fn main() {}
```

Dropping the link ends it. The kernel decides what happens to users. A TCP
connection keeps the algorithm that it has, and tasks return from your
scheduler to the normal one. `Link::replace` changes to another structure
without a gap, if the kernel supports that for its kind.

| Need | Use |
|---|---|
| A number that is known only at run time, such as a descriptor | `Object::structure_mut` before `struct_ops` |
| A kind that refuses links, or Linux before 6.4 | `Object::register` |
| A structure that a module defines | The types of `ModuleTypes` in place of the kernel's |
| A `syscall` program that acts on your scheduler | `ProgramFd::associate` |

Such functions can call others that Linux keeps for them, as
[another example](../examples/latency/kernel/src/bin/extensions.rs) does to
delay packets and to send a request inside io_uring.

The [complete example](../examples/latency/kernel/src/bin/structures.rs)
extends TCP, the scheduler, packet queues, io_uring, HID and SMC. Try it with
`guest.py --struct-ops`.

Linux passes some sets of CPUs as places in an [arena](maps.md#share-memory-with-pointers).
Such a parameter is an `ArenaPtr<T>`, and `Arena::slot` opens it. A
`sched_ext_ops_cid` scheduler always needs an arena: use the same one in all its
functions that use any.

### Choose a cgroup

From Linux 7.4 some structures work for one cgroup and the groups in it.
`bpf_tcp_ops` is the first. Its functions choose timeouts and windows, follow a
connection and add options to its packets.

```text
#[struct_ops]
static HASTE: bpf_tcp_ops = bpf_tcp_ops {
    timeout_init: hurry,
};
```

```rust,no_run
# fn register(object: &mut rsl_ebpf::loader::Object, kernel: &rsl_ebpf::btf::Btf<'_>) -> Result<(), Box<dyn std::error::Error>> {
use rsl_ebpf::program::AttachOptions;

let group = std::fs::File::open("/sys/fs/cgroup/web")?;
let haste = object.struct_ops("HASTE", kernel)?;
let link = haste.attach_to(&group, &AttachOptions::new())?;
# Ok(()) }
# fn main() {}
```

Several can work for one group. The options say which comes first, and
`raw::get_retval` tells a function what the one before it chose.

## Read a per-CPU variable

```text
let queue = per_cpu!(runqueues);
let this = queue.load(field!(rq.nr_running: u32));
if let Some(first) = per_cpu!(runqueues, 0) {
    let other = first.load(field!(rq.nr_running: u32));
}
```

## Give the host the kernel's types

`bind` refuses such an object and names what it needs. Use `bind_for` with
the kernel, or `bind_with` for functions of modules as well. A generated
`Observer` has `prepare_for` and `prepare_with`.

```rust,no_run
# fn load(object: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::ModuleTypes;

let kernel = std::fs::read("/sys/kernel/btf/vmlinux")?;
let kernel = Btf::parse(&kernel)?;
let tracking = ModuleTypes::open("nf_conntrack")?;
let modules = [tracking.parse(&kernel)?];
let plan = Image::parse(object)?.bind_with(&Globals::default(), &kernel, &modules)?;
let object = plan.load()?;
# Ok(()) }
# fn main() {}
```

[This example](../examples/latency/kernel/src/bin/modules.rs) calls the functions
of seven modules. Try it with `guest.py --module-functions`.

The module has to be loaded, and stay loaded until your programs are.

## Support kernels that lack something

Binding fails if the kernel lacks a name that the program uses. To handle
that in the program instead, check for it.

```text
let state = if kernel_has!(task_struct.__state) {
    task.load(field!(task_struct.__state: u32))
} else if kernel_has!(task_struct.state) {
    task.load(field!(task_struct.state: u64)) as u32
} else {
    0
};

if kernel_has!(fn bpf_task_from_vpid) {
    // SAFETY: …
    let task = unsafe { bpf_task_from_vpid(pid) };
}
```

Here both members need a check, because each kernel lacks one of them. A
check for `task_struct` alone would not help: a kernel that has the structure
still lacks one member. If the whole structure is absent, its check covers all
of its members.

`kernel_has!` also takes `static name` for a variable and `enum name::VALUE`.
Linux knows the answer too. It does not look at the branch that this kernel
rules out, so that branch can use what does not exist. If a use is reachable
after all, Linux refuses the program with `invalid func unknown#2002000000`.

### Follow a changed signature

A hook or a member of a structure can change its parameters. Then
`kernel_has!` does not help, since Linux checks a program against the hook that
it names. Write one program for each form and let the host pick. Linux 7.4 for
example put the owners that a mount maps in front of the parameters of
`inode_mkdir`:

```text
#[lsm(inode_mkdir)]
fn made(parent: KernelPtr<u8>, entry: KernelPtr<u8>, mode: u16, previous: i32) -> i32 { … }

#[lsm(inode_mkdir)]
fn made_mapped(owners: KernelPtr<u8>, parent: KernelPtr<u8>, entry: KernelPtr<u8>, mode: u16, previous: i32) -> i32 { … }
```

```rust,no_run
# fn choose(kernel: &rsl_ebpf::btf::Btf<'_>) -> Result<&'static str, Box<dyn std::error::Error>> {
let hook = kernel.definition_by_id(kernel.function_id("bpf_lsm_inode_mkdir")?)?;
let signature = hook.signature().ok_or("not a function")?;
let program = match signature.parameters().len() {
    3 => "made",
    _ => "made_mapped",
};
# Ok(program) }
# fn main() {}
```

Load and attach only that one. For a structure, look for the member with
`kernel.unique_struct("tcp_congestion_ops")?.member("tso_segs")`.

[Previous · Follow a datagram](packets.md) · [Guide](README.md) · [Glossary](terms.md)
