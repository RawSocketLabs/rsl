//! Programs for a network card. They use no global variables, because Linux
//! keeps those in maps that a card cannot hold.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Action, Classifier, Context, Verdict, Xdp};
use rsl_ebpf::producer::{Array, HashMap, Update, map, tc, tc_action, xdp};

rsl_ebpf::object!(license: "GPL");

/// Packets in the card.
#[map]
static TOTAL: Array<u64> = Array::new(2);

/// Packets in the card by queue.
#[map]
static QUEUES: HashMap<u32, u64> = HashMap::new(2);

/// A map that stays in the memory of the host.
#[map]
static HOST: Array<u64> = Array::new(1);

#[inline(always)]
fn count(total: &'static Array<u64>) {
    let seen = total.get(0).unwrap_or(0);
    let _ = total.set(0, &(seen + 1));
}

#[xdp]
fn receive(ctx: Context<Xdp>) -> Verdict<Xdp> {
    count(&TOTAL);
    let queue = ctx.queue();
    let seen = QUEUES.get(&queue).unwrap_or(0);
    let _ = QUEUES.update(&queue, &(seen + 1), Update::Any);
    ctx.pass()
}

/// Runs in the driver while `receive` is in the card.
#[xdp]
fn after(ctx: Context<Xdp>) -> Verdict<Xdp> {
    count(&HOST);
    ctx.pass()
}

/// Linux refuses this in a card, because of its map.
#[xdp]
fn misplaced(ctx: Context<Xdp>) -> Verdict<Xdp> {
    count(&HOST);
    ctx.pass()
}

#[tc]
fn classify(ctx: Context<Classifier>) -> Verdict<Classifier> {
    count(&TOTAL);
    ctx.next()
}

/// No card runs an action.
#[tc_action]
fn act(ctx: Context<Action>) -> Verdict<Action> {
    ctx.next()
}
