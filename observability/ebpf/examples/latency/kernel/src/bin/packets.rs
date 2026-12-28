//! One pass-through observer per packet hook, plus a second ingress
//! observer to prove that the classifier chain continues. The guest
//! supplies a private loopback interface, cgroup and UDP sockets.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::Counters;

rsl_ebpf::license!("GPL");
rsl_ebpf::map!(static PACKETS: Counters = Counters::new(7));

rsl_ebpf::program!(
    socket fn receive(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(0);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    xdp fn device(ctx) {
        if ctx.ingress_ifindex() != 0 {
            let _ = PACKETS.increment(1);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    tcx_ingress fn incoming(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(2);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    tcx_ingress fn downstream(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(3);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    tcx_egress fn outgoing(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(4);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    cgroup_ingress fn group_in(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(5);
        }
        ctx.pass()
    }
);

rsl_ebpf::program!(
    cgroup_egress fn group_out(ctx) {
        if ctx.packet_len() >= 8 {
            let _ = PACKETS.increment(6);
        }
        ctx.pass()
    }
);

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
