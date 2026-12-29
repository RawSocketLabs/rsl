//! One program for each way to observe or change a function, a security
//! decision or a kernel object. The guest installs one at a time and checks
//! its count and the last value that it noted.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{
    Context, FEntry, FSession, Infrared, KProbe, KProbeSession, KRetProbe, LsmCgroup,
    RawTracePoint, Syscall, UProbe, UProbeSession, URetProbe, Verdict,
};
use rsl_ebpf::producer::{Global, KernelPtr, ThreadFilter};
use rsl_ebpf::producer::{
    fentry, fentry_multi, fexit_multi, fmod_ret, fsession, fsession_multi, global, iter,
    kernel_has, kprobe, kprobe_multi, kprobe_session, kretprobe, kretprobe_multi, lirc_mode2, lsm,
    lsm_cgroup, raw_tp, raw_tp_writable, syscall, syscall_enter, tp_btf, uprobe, uprobe_multi,
    uprobe_session, uretprobe_multi,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

#[path = "../getpid.rs"]
mod getpid;

use getpid::is_getpid;

rsl_ebpf::object!(license: "GPL");

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

/// Result that `modify` gives to the function.
#[global]
static REPLY: Global<u32> = Global::new(0);

/// Loaded without a link. Running it makes the kernel call its own test
/// functions.
#[fentry(bpf_fentry_test2)]
fn trigger() {}

#[fentry(bpf_fentry_test1, sleepable)]
fn entry(ctx: Context<FEntry>, a: i32) {
    if a == 1 {
        note(0, ctx.cookie());
    }
}

#[fsession(bpf_fentry_test1)]
fn session(_: Context<FSession>, a: i32, result: i32) {
    if a == 1 {
        note(1, u64::from(result.unsigned_abs()));
    }
}

#[fentry_multi]
fn entries(ctx: Context<FEntry>) {
    note(2, ctx.cookie());
}

#[fexit_multi]
fn exits() {
    note(3, 0);
}

#[fsession_multi]
fn sessions(ctx: Context<FSession>) {
    let shared = ctx.shared();
    if ctx.is_return() {
        note(4, shared.get() ^ 0x55);
    } else {
        shared.set(0x55);
        note(4, 0);
    }
}

#[fmod_ret(bpf_modify_return_test)]
fn modify() -> i32 {
    note(5, 0);
    REPLY.get().cast_signed()
}

#[fmod_ret(bpf_modify_return_test2)]
fn modify_more(_: i32, _: u64, c: i16, d: i32, _: u64, f: i8, g: i32) -> i32 {
    note(43, u64::from((c == 3 && d == 4 && f == 6 && g == 7) as u32));
    REPLY.get().cast_signed()
}

unsafe extern "C" {
    fn crash_kexec(registers: *const u8);
}

/// Start the kernel that is kept for a crash. The guest has none, so the call
/// returns. A program needs `CAP_SYS_BOOT` for it.
#[tp_btf(sys_enter)]
fn crash(registers: KernelPtr<u8>, id: u64) {
    if is_getpid(id) && OWNER.is_current() && kernel_has!(fn crash_kexec) {
        // SAFETY: The tracepoint passes the registers of this thread.
        unsafe { crash_kexec(registers.address() as *const u8) };
        note(44, 0);
    }
}

/// Fails a system call, which returns a `long`. Linux keeps all 64 bits, so
/// the process sees an error only if the sign fills them.
#[fmod_ret]
fn denied() -> i32 {
    if !OWNER.is_current() {
        return 0;
    }
    note(42, 0);
    -13
}

#[lsm(file_open, sleepable)]
fn secure(_file: KernelPtr<u8>, previous: i32) -> i32 {
    if !OWNER.is_current() {
        return previous;
    }
    note(6, u64::from(previous.unsigned_abs()));
    -13
}

#[lsm_cgroup(socket_bind)]
fn secure_group(ctx: Context<LsmCgroup>) -> Verdict<LsmCgroup> {
    note(7, 0);
    ctx.deny()
}

#[iter(task)]
fn tasks(task: KernelPtr<u8>) {
    // The last call has no task.
    if task.address() != 0 {
        note(8, 0);
    }
}

#[kprobe_multi]
fn probes(ctx: Context<KProbe>) {
    note(9, ctx.cookie());
}

#[kretprobe_multi]
fn returns(ctx: Context<KRetProbe>) {
    note(10, ctx.cookie());
}

#[kprobe_session]
fn probe_session(ctx: Context<KProbeSession>) -> Verdict<KProbeSession> {
    note(11, 0);
    ctx.follow()
}

#[kprobe_session]
fn probe_entry_only(ctx: Context<KProbeSession>) -> Verdict<KProbeSession> {
    note(12, 0);
    ctx.skip_return()
}

#[uprobe_multi]
fn user_probes(ctx: Context<UProbe>) {
    note(13, ctx.cookie());
}

#[uretprobe_multi]
fn user_returns(ctx: Context<URetProbe>) {
    note(14, ctx.cookie());
}

#[uprobe_session]
fn user_session(ctx: Context<UProbeSession>) -> Verdict<UProbeSession> {
    let shared = ctx.shared();
    if ctx.is_return() {
        note(15, shared.get());
    } else {
        shared.set(ctx.cookie());
        note(15, ctx.cookie());
    }
    ctx.follow()
}

#[uprobe(sleepable)]
fn user_sleepable(ctx: Context<UProbe>) {
    note(16, ctx.cookie());
}

/// Replace the result of a test run, which this event passes by pointer.
#[raw_tp_writable(bpf_test_finish)]
fn finish(ctx: Context<RawTracePoint>) {
    note(17, 0);

    // SAFETY: The first argument of this event is the address of an int
    // that Linux lets the program change.
    unsafe {
        let result = ctx.arg(0) as *mut i32;
        result.write_volatile(-85);
    }
}

// Linux passes (regs, id).
#[raw_tp(sys_enter, sleepable)]
fn raw(ctx: Context<RawTracePoint>, _regs: u64, id: u64) {
    if is_getpid(id) && OWNER.is_current() {
        note(18, ctx.cookie());
    }
}

#[tp_btf(sys_enter, sleepable)]
fn typed(_regs: u64, id: u64) {
    if is_getpid(id) && OWNER.is_current() {
        note(19, 0);
    }
}

#[syscall_enter(getpid, sleepable)]
fn event() {
    if OWNER.is_current() {
        note(20, 0);
    }
}

#[syscall]
fn double(ctx: Context<Syscall>) -> i32 {
    let [value, _] = ctx.input::<[u64; 2]>();
    ctx.output(&[value, value * 2]);
    note(21, value);
    7
}

/// The host points this at a function of another BPF program or a module.
#[fentry]
fn elsewhere() {
    note(22, 0);
}

/// The host points this at functions of a module.
#[fentry_multi]
fn module_entries(ctx: Context<FEntry>) {
    note(25, ctx.cookie());
}

#[kprobe(bpf_fentry_test1)]
fn probe(ctx: Context<KProbe>) {
    note(23, ctx.cookie());
}

/// Linux calls this with the numbers from 16 to 21. The third is a `short` and
/// the fourth an `int`. Notes one bit for each argument that is wrong.
#[kprobe(bpf_fentry_test6)]
fn six(ctx: Context<KProbe>) {
    // The sixth argument is on the stack of s390x.
    let s390x = kernel_has!(pt_regs.last_break);
    let sixth = if s390x { Some(21) } else { ctx.argument(5) };
    let whole = [
        (0, ctx.argument(0)),
        (1, ctx.argument(1)),
        (2, ctx.argument(2).map(|value| value & 0xffff)),
        (3, ctx.argument(3).map(|value| value & 0xffff_ffff)),
        (4, ctx.argument(4)),
        (5, sixth),
    ];
    let mut wrong = 0;
    for (index, value) in whole {
        if value != Some(16 + index) {
            wrong |= 1 << index;
        }
    }

    // Behind the last register of each processor.
    let x86_64 = kernel_has!(pt_regs.r15);
    if ctx.argument(5).is_some() == s390x
        || ctx.argument(6).is_some() == (s390x || x86_64)
        || ctx.argument(8).is_some()
    {
        wrong |= 1 << 8;
    }
    note(40, wrong);
}

#[kretprobe(bpf_fentry_test6)]
fn sum(ctx: Context<KRetProbe>) {
    let result = ctx.result().map(|value| value & 0xffff_ffff);
    note(41, result.unwrap_or(0));
}

/// Observe the pulses of an infrared receiver. One of 500 microseconds is a
/// key, and one of 550 repeats it and moves the pointer.
#[lirc_mode2]
fn pulses(ctx: Context<Infrared>) {
    const PULSE: u32 = 0x0100_0000;
    const NEC: u32 = 9;
    if ctx.sample_kind() == PULSE {
        note(24, u64::from(ctx.microseconds()));
        match ctx.microseconds() {
            500 => ctx.key_down(NEC, 0x1234, true),
            550 => {
                ctx.repeat();
                ctx.move_pointer(3, -4);
            }
            _ => {}
        }
    }
}
