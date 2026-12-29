//! Numbers that depend on the processor and are no types of the kernel, so
//! programs cannot ask for them.

use rsl_ebpf::producer::kernel_has;

/// `SOL_SOCKET` for the processor that the program runs on. MIPS alone among
/// those that the tests run on has a number of its own.
#[inline(always)]
pub fn socket_level() -> i32 {
    if kernel_has!(pt_regs.cp0_epc) {
        0xffff
    } else {
        1
    }
}
