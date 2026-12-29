//! The number of the system call `getpid`, which depends on the processor.

use rsl_ebpf::kernel_has;

pub fn is_getpid(id: u64) -> bool {
    id == if kernel_has!(pt_regs.r15) {
        39
    } else if kernel_has!(pt_regs.last_break)
        || kernel_has!(user_pt_regs.gpr)
        || kernel_has!(pt_regs.uregs)
    {
        20
    } else if kernel_has!(pt_regs.cp0_epc) {
        5038
    } else {
        172
    }
}
