//! Observe one guest-owned C function, on any of four processors. Only count arguments that
//! agree with the test contract. No string or user memory access is needed.

#![no_std]
#![no_main]

use rsl_ebpf::kernel_has;
use rsl_ebpf::producer::context::{Context, UProbe, URetProbe, Usdt};
use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{
    aarch64, arm, loongarch64, mips64, powerpc, powerpc64, riscv64, s390x, x86_64,
};
use rsl_ebpf::producer::{global, map, uprobe, uretprobe, usdt};

rsl_ebpf::object!(license: "GPL");

#[map]
static CALLS: Counters = Counters::new(6);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

fn selected() -> bool {
    if OWNER.is_current() {
        return true;
    }

    // A diagnostic count for the sibling-thread test, with no event data.
    let _ = CALLS.increment(4);
    false
}

fn record(slot: u32, valid: bool) {
    let index = if valid { slot } else { 5 };
    let _ = CALLS.increment(index);
}

#[uprobe]
fn enter(ctx: Context<UProbe>) {
    if selected() {
        record(0, ctx.argument(0) == Some(41));
    }
}

#[uretprobe]
fn leave(ctx: Context<URetProbe>) {
    if selected() {
        record(1, ctx.result() == Some(42));
    }
}

#[usdt]
fn phase(ctx: Context<Usdt>) {
    if !selected() {
        return;
    }

    // SAFETY: Each branch runs on the machine that it is for. The host
    // verified the register expression separately at each cookie.
    unsafe {
        if kernel_has!(pt_regs.r15) {
            use x86_64::Register::{Rdi, Rsi};
            match ctx.cookie() {
                1 => record(2, ctx.x86_register(Rdi) == 41),
                2 => record(3, ctx.x86_register(Rsi) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(pt_regs.last_break) {
            use s390x::Register::{R2, R3};
            match ctx.cookie() {
                1 => record(2, ctx.s390x_register(R2) == 41),
                2 => record(3, ctx.s390x_register(R3) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(pt_regs.badaddr) {
            use riscv64::Register::{A0, A1};
            match ctx.cookie() {
                1 => record(2, ctx.riscv64_register(A0) == 41),
                2 => record(3, ctx.riscv64_register(A1) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(user_pt_regs.softe) {
            use powerpc64::Register::{R3, R4};
            match ctx.cookie() {
                1 => record(2, ctx.powerpc64_register(R3) == 41),
                2 => record(3, ctx.powerpc64_register(R4) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(user_pt_regs.csr_era) {
            use loongarch64::Register::{A0, A1};
            match ctx.cookie() {
                1 => record(2, ctx.loongarch64_register(A0) == 41),
                2 => record(3, ctx.loongarch64_register(A1) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(pt_regs.cp0_epc) {
            use mips64::Register::{A0, A1};
            match ctx.cookie() {
                1 => record(2, ctx.mips64_register(A0) == 41),
                2 => record(3, ctx.mips64_register(A1) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(user_pt_regs.mq) {
            use powerpc::Register::{R3, R4};
            match ctx.cookie() {
                1 => record(2, ctx.powerpc_register(R3) == 41),
                2 => record(3, ctx.powerpc_register(R4) == 42),
                _ => record(5, false),
            }
        } else if kernel_has!(pt_regs.uregs) {
            use arm::Register::{R0, R1};
            match ctx.cookie() {
                1 => record(2, ctx.arm_register(R0) == 41),
                2 => record(3, ctx.arm_register(R1) == 42),
                _ => record(5, false),
            }
        } else {
            use aarch64::Register::{X0, X1};
            match ctx.cookie() {
                1 => record(2, ctx.aarch64_register(X0) == 41),
                2 => record(3, ctx.aarch64_register(X1) == 42),
                _ => record(5, false),
            }
        }
    }
}
