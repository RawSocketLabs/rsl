//! Programs for classic traffic control and for routes. Each counts its
//! packets and notes their protocol.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{
    Action, Classifier, Context, Route, RouteReceive, RouteTransmit, Verdict,
};
use rsl_ebpf::producer::{lwt_in, lwt_out, lwt_seg6local, lwt_xmit, tc, tc_action};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

/// Length of the guest's test frame. The kernel sends packets of its own.
const FRAME: u32 = 64;

/// Let the next filter decide.
#[tc]
fn through(ctx: Context<Classifier>) -> Verdict<Classifier> {
    if ctx.packet_len() == FRAME {
        note(0, u64::from(ctx.ether_type()));
    }
    ctx.next()
}

/// End the classification.
#[tc]
fn stop(ctx: Context<Classifier>) -> Verdict<Classifier> {
    if ctx.packet_len() == FRAME {
        note(1, u64::from(ctx.ether_type()));
    }
    ctx.pass()
}

#[tc_action]
fn act(ctx: Context<Action>) -> Verdict<Action> {
    if ctx.packet_len() == FRAME {
        note(2, u64::from(ctx.ether_type()));
    }
    ctx.next()
}

#[lwt_in]
fn received(ctx: Context<RouteReceive>) -> Verdict<RouteReceive> {
    note(3, u64::from(ctx.ether_type()));
    ctx.pass()
}

#[lwt_out]
fn sent(ctx: Context<Route>) -> Verdict<Route> {
    note(4, u64::from(ctx.ether_type()));
    ctx.pass()
}

/// For a route in the place of another one.
#[lwt_out]
fn other(ctx: Context<Route>) -> Verdict<Route> {
    note(5, u64::from(ctx.ether_type()));
    ctx.drop()
}

#[lwt_xmit]
fn transmitted(ctx: Context<RouteTransmit>) -> Verdict<RouteTransmit> {
    note(6, u64::from(ctx.ether_type()));
    ctx.drop()
}

#[lwt_seg6local]
fn segment(ctx: Context<Route>) -> Verdict<Route> {
    note(7, u64::from(ctx.ether_type()));
    ctx.drop()
}
