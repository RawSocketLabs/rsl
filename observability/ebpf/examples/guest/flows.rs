//! A flow table, where the kernel keeps connections that it forwards, so that
//! a program can find one.

use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, Ipv6Addr};

use rsl_ebpf::program::{Hook, XdpMode};

use super::Result;
use super::helpers::App;
use super::netlink::{self, Pair, inject, modules};
use super::network::{NEW, attribute, exchange, message, routing};
use super::structures::wait;

/// Networks at the two interfaces, by their third number.
const NEAR: u8 = 1;
const FAR: u8 = 2;

/// Slot of the program `flowing`.
const SLOT: u32 = 13;

/// Forward packets of one connection, and let a program find its flow once
/// the kernel has put it into the table.
pub(super) fn found(app: &mut App) -> Result<()> {
    /// Whether this host forwards packets.
    const FORWARD: &str = "/proc/sys/net/ipv4/ip_forward";
    let needed = ["nft_flow_offload", "nf_flow_table_inet", "veth"];
    if !modules(&needed, "a flow for bpf_xdp_flow_lookup")? {
        return Ok(());
    }
    let near = pair("rslnear", NEAR)?;
    let far = pair("rslfar", FAR)?;
    neighbour(near, NEAR)?;
    neighbour(far, FAR)?;
    let before = fs::read(FORWARD)?;
    fs::write(FORWARD, "1")?;
    change(&table()).map_err(|error| format!("adding a flow table: {error}"))?;
    let link = app.install(Hook::Xdp(near.here, XdpMode::Driver), "flowing")?;

    // The first packet starts the connection and the second the flow.
    let packet = datagram();
    wait("the flow", || {
        inject(near, 0x0800, &packet)?;
        std::thread::sleep(std::time::Duration::from_millis(10));
        Ok(app.notes.count(SLOT)? > app.notes.count(SLOT + 32)?)
    })?;
    app.clean("flowing", SLOT)?;
    drop(link);

    // The first packet had no flow, so it is the lookup that decides.
    assert!(app.notes.count(SLOT + 32)? > 0, "a flow before its packets");
    change(&message(kind(2), 0, &body(&[text(1, TABLE)])))?;
    fs::write(FORWARD, before)?;
    writeln!(io::stdout(), "a program found a forwarded connection")?;
    Ok(())
}

fn pair(name: &'static str, network: u8) -> Result<Pair> {
    let six = Ipv6Addr::new(0xfd06, u16::from(network), 0, 0, 0, 0, 0, 1);
    netlink::pair(name, Ipv4Addr::new(10, 6, network, 1), six)
}

/// Say which hardware address the host at the other end has, which a flow
/// needs in both directions.
fn neighbour(pair: Pair, network: u8) -> io::Result<()> {
    const NEW_NEIGHBOUR: u16 = 28;
    const PERMANENT: u16 = 0x80;
    let mut body = vec![2, 0, 0, 0];
    body.extend(pair.here.get().to_ne_bytes());
    body.extend(PERMANENT.to_ne_bytes());
    body.extend([0, 0]);
    body.extend(attribute(1, &[10, 6, network, 2]));
    body.extend(attribute(2, &[2, 0, 0, 0, 0, 1]));
    routing(NEW_NEIGHBOUR, NEW, &body)
}

/// An empty UDP datagram from the near network to the far one.
fn datagram() -> [u8; 28] {
    let mut packet = [0; 28];
    packet[..12].copy_from_slice(&[0x45, 0, 0, 28, 0, 0, 0, 0, 64, 17, 0, 0]);
    packet[12..16].copy_from_slice(&[10, 6, NEAR, 2]);
    packet[16..20].copy_from_slice(&[10, 6, FAR, 2]);
    let sum = super::attached::checksum(&packet[..20]);
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
    packet[20..].copy_from_slice(&[0x1b, 0x58, 0x1b, 0x59, 0, 8, 0, 0]);
    packet
}

/// Names of the table and of the flow table and the chain inside of it.
const TABLE: &str = "rsl";
const FLOWS: &str = "flows";
const CHAIN: &str = "forward";

/// Number of a message to nftables.
fn kind(message: u16) -> u16 {
    const NFTABLES: u16 = 10;
    NFTABLES << 8 | message
}

/// The body of a message about IPv4.
fn body(attributes: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![2, 0, 0, 0];
    body.extend(attributes.concat());
    body
}

fn text(id: u16, text: &str) -> Vec<u8> {
    attribute(id, &[text.as_bytes(), &[0]].concat())
}

fn number(id: u16, number: u32) -> Vec<u8> {
    attribute(id, &number.to_be_bytes())
}

/// An attribute that holds others.
fn nested(id: u16, attributes: &[Vec<u8>]) -> Vec<u8> {
    attribute(id | 0x8000, &attributes.concat())
}

/// `flow add @flows` for everything that the host forwards.
fn table() -> Vec<u8> {
    const FORWARD: u32 = 2;
    let devices = [text(1, "rslnear"), text(1, "rslfar")];
    let hook = nested(3, &[number(1, 0), number(2, 0), nested(3, &devices)]);
    let flows = body(&[text(1, TABLE), text(2, FLOWS), hook]);
    let hook = nested(4, &[number(1, FORWARD), number(2, 0)]);
    let chain = body(&[text(1, TABLE), text(3, CHAIN), hook, text(7, "filter")]);
    let expression = nested(1, &[text(1, "flow_offload"), nested(2, &[text(1, FLOWS)])]);
    let rule = body(&[text(1, TABLE), text(2, CHAIN), nested(4, &[expression])]);
    [
        message(kind(0), NEW, &body(&[text(1, TABLE)])),
        message(kind(22), NEW, &flows),
        message(kind(3), NEW, &chain),
        message(kind(6), NEW | libc::NLM_F_APPEND, &rule),
    ]
    .concat()
}

/// Let nftables do all changes or none.
fn change(messages: &[u8]) -> io::Result<()> {
    const BEGIN: u16 = 16;
    const END: u16 = 17;
    let part = [0, 0, 0, 10];
    let mut batch = message(BEGIN, 0, &part);
    batch.extend(messages);
    batch.extend(message(END, libc::NLM_F_ACK, &part));
    exchange(libc::NETLINK_NETFILTER, &batch)
}
