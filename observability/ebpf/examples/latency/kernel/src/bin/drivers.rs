//! Programs for drivers of real network cards. Each frame of the test says
//! what should happen to it.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, Verdict, Xdp};
use rsl_ebpf::producer::{DeviceMap, Otherwise, XdpSockets, map, xdp};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

/// Type of the test's Ethernet frames, one that is free for experiments.
const EXPERIMENT: [u8; 2] = 0x88b5u16.to_be_bytes();

/// Another card.
#[map]
static OTHER: DeviceMap = DeviceMap::new(1);

/// A socket for the first queue of this card.
#[map]
static SOCKETS: XdpSockets = XdpSockets::new(1);

/// Size of the frame that has several parts.
const LARGE: usize = 8000;

/// The start of a frame.
type Start = [u8; 15];

/// Obey the byte behind the Ethernet header.
#[xdp]
fn obey(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let Some(start) = ctx.read::<Start>(0) else {
        return ctx.pass();
    };
    if [start[12], start[13]] != EXPERIMENT {
        return ctx.pass();
    }
    let order = start[14];
    note(u32::from(order), ctx.packet_len());
    match order {
        1 => ctx.drop(),
        2 if turn(&ctx, &start) => ctx.transmit(),
        3 if turn(&ctx, &start) => OTHER.redirect(&ctx, 0, Otherwise::Abort),
        4 => SOCKETS.redirect(&ctx, ctx.queue(), Otherwise::Abort),
        _ => ctx.pass(),
    }
}

/// Address the frame to its sender, and say in the sender's place why.
#[inline(always)]
fn turn(ctx: &Context<Xdp>, start: &Start) -> bool {
    let [.., order] = *start;
    let mut addresses = [2, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, order];
    addresses[..6].copy_from_slice(&start[6..12]);
    ctx.write(0, &addresses)
}

/// Some drivers accept redirected frames only while they run a program.
#[xdp]
fn idle(ctx: Context<Xdp>) -> Verdict<Xdp> {
    ctx.pass()
}

/// Read both ends of a frame, if its last byte is outside of the first part.
#[xdp(frags)]
fn whole(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let Some(start) = ctx.read::<Start>(0) else {
        return ctx.pass();
    };
    if [start[12], start[13]] != EXPERIMENT {
        return ctx.pass();
    }
    if ctx.read::<u8>(LARGE - 1).is_some() {
        return ctx.drop();
    }
    let size = ctx.packet_len();
    let last = u32::try_from(size - 1).unwrap_or(0);
    if let Ok(last) = ctx.load::<u8>(last) {
        note(5, size << 8 | u64::from(last));
    }
    ctx.drop()
}
