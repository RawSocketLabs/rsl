//! One program for each decision that a cgroup can take for its members.
//! Clients use port 4000 and servers port 4001. The programs translate, so
//! the guest sees from the ports alone whether a program ran.

#![no_std]
#![no_main]

use core::net::{Ipv4Addr, Ipv6Addr};

use rsl_ebpf::producer::context::{
    CgroupDevice, CgroupSock, CgroupSockAddr, CgroupSockOpt, CgroupSysctl, Context, SockOps,
    Verdict,
};
use rsl_ebpf::producer::{
    cgroup_bind4, cgroup_bind6, cgroup_connect_unix, cgroup_connect4, cgroup_connect6, cgroup_dev,
    cgroup_getpeername_unix, cgroup_getpeername4, cgroup_getpeername6, cgroup_getsockname_unix,
    cgroup_getsockname4, cgroup_getsockname6, cgroup_getsockopt, cgroup_post_bind4,
    cgroup_post_bind6, cgroup_recvmsg_unix, cgroup_recvmsg4, cgroup_recvmsg6, cgroup_sendmsg_unix,
    cgroup_sendmsg4, cgroup_sendmsg6, cgroup_setsockopt, cgroup_sock_create, cgroup_sock_release,
    cgroup_sysctl, sockops,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

const FRONT: u16 = 4000;
const BACK: u16 = 4001;

/// Exchange one port for the other and note the one that was there.
fn translate(ctx: &Context<CgroupSockAddr>, slot: u32, from: u16, to: u16) {
    if ctx.port() == from {
        note(slot, u64::from(from));
        ctx.set_port(to);
    }
}

#[cgroup_sock_create]
fn create(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(0, u64::from(ctx.protocol()));
    ctx.set_mark(7);
    ctx.allow()
}

#[cgroup_sock_release]
fn release(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(1, u64::from(ctx.protocol()));
    ctx.allow()
}

#[cgroup_post_bind4]
fn after_bind4(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(2, u64::from(ctx.local_port()));
    if ctx.local_ip4() == Ipv4Addr::LOCALHOST {
        ctx.deny()
    } else {
        ctx.allow()
    }
}

#[cgroup_post_bind6]
fn after_bind6(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(3, u64::from(ctx.local_port()));
    if ctx.local_ip6() == Ipv6Addr::LOCALHOST {
        ctx.deny()
    } else {
        ctx.allow()
    }
}

#[cgroup_bind4]
fn bind4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 4, FRONT, BACK);
    ctx.allow()
}

#[cgroup_bind6]
fn bind6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 5, FRONT, BACK);
    ctx.allow()
}

/// The client asks for an address where nothing listens.
#[cgroup_connect4]
fn connect4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    if ctx.ip4() == Ipv4Addr::new(192, 0, 2, 1) {
        ctx.set_ip4(Ipv4Addr::LOCALHOST);
        translate(&ctx, 6, FRONT, BACK);
    }
    ctx.allow()
}

#[cgroup_connect6]
fn connect6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    if ctx.ip6() == Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1) {
        ctx.set_ip6(Ipv6Addr::LOCALHOST);
        translate(&ctx, 7, FRONT, BACK);
    }
    ctx.allow()
}

#[cgroup_connect_unix]
fn connect_unix(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(8, 0);
    ctx.allow()
}

#[cgroup_sendmsg_unix]
fn sendmsg_unix(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(9, 0);
    ctx.allow()
}

#[cgroup_recvmsg_unix]
fn recvmsg_unix(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(10, 0);
    ctx.allow()
}

#[cgroup_getpeername_unix]
fn getpeername_unix(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(11, 0);
    ctx.allow()
}

#[cgroup_getsockname_unix]
fn getsockname_unix(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(12, 0);
    ctx.allow()
}

#[cgroup_sendmsg4]
fn sendmsg4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 13, FRONT, BACK);
    ctx.allow()
}

#[cgroup_sendmsg6]
fn sendmsg6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 14, FRONT, BACK);
    ctx.allow()
}

#[cgroup_recvmsg4]
fn recvmsg4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 15, BACK, FRONT);
    ctx.allow()
}

#[cgroup_recvmsg6]
fn recvmsg6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 16, BACK, FRONT);
    ctx.allow()
}

#[cgroup_getpeername4]
fn getpeername4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 17, BACK, FRONT);
    ctx.allow()
}

#[cgroup_getpeername6]
fn getpeername6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 18, BACK, FRONT);
    ctx.allow()
}

#[cgroup_getsockname4]
fn getsockname4(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 19, BACK, FRONT);
    ctx.allow()
}

#[cgroup_getsockname6]
fn getsockname6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    translate(&ctx, 20, BACK, FRONT);
    ctx.allow()
}

/// `SOL_SOCKET` with `SO_KEEPALIVE`, which MIPS numbers in its own way.
const KEEPALIVE: [(i32, i32); 2] = [(1, 9), (0xffff, 8)];
const IPPROTO_IP: i32 = 0;
const IP_TTL: i32 = 2;

/// Claim that keepalive is on.
#[cgroup_getsockopt]
fn getsockopt(ctx: Context<CgroupSockOpt>) -> Verdict<CgroupSockOpt> {
    let asked = (ctx.level(), ctx.option());
    if (asked == KEEPALIVE[0] || asked == KEEPALIVE[1]) && ctx.write(0, &1i32) {
        note(21, u64::from(ctx.value_len().unsigned_abs()));
        ctx.set_result(0);
    }
    ctx.allow()
}

/// Force one time to live.
#[cgroup_setsockopt]
fn setsockopt(ctx: Context<CgroupSockOpt>) -> Verdict<CgroupSockOpt> {
    if ctx.level() == IPPROTO_IP
        && ctx.option() == IP_TTL
        && let Some(asked) = ctx.read::<u32>(0)
        && ctx.write(0, &42u32)
    {
        note(22, u64::from(asked));
    }
    ctx.allow()
}

#[cgroup_sysctl]
fn sysctl(ctx: Context<CgroupSysctl>) -> Verdict<CgroupSysctl> {
    if ctx.writes() {
        note(23, u64::from(ctx.position()));
        ctx.deny()
    } else {
        ctx.allow()
    }
}

#[cgroup_dev]
fn device(ctx: Context<CgroupDevice>) -> Verdict<CgroupDevice> {
    if ctx.is_character() && ctx.writes() && !ctx.creates() {
        note(24, u64::from(ctx.major() << 8 | ctx.minor()));
        ctx.deny()
    } else {
        ctx.allow()
    }
}

/// Count established connections and turn on congestion notification.
#[sockops]
fn connection(ctx: Context<SockOps>) {
    const ACTIVE_ESTABLISHED: u32 = 4;
    const PASSIVE_ESTABLISHED: u32 = 5;
    const NEEDS_ECN: u32 = 6;
    match ctx.operation() {
        operation @ (ACTIVE_ESTABLISHED | PASSIVE_ESTABLISHED) => note(25, u64::from(operation)),
        NEEDS_ECN => ctx.reply(1),
        _ => {}
    }
}

/// With `second`, shows which of two programs runs last.
#[cgroup_sock_create]
fn first(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(26, 1);
    ctx.allow()
}

#[cgroup_sock_create]
fn second(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    note(26, 2);
    ctx.allow()
}
