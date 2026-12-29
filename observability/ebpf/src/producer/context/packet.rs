//! Change, measure and route packets.

use core::net::IpAddr;
use core::ptr::null_mut;

use super::{
    Action, Classifier, Context, Netkit, RouteTransmit, SkBuff, SkMessage, TcxEgress, TcxIngress,
    Verdict, Xdp, XdpFrame,
};
use crate::Plain;
use crate::producer::address::{Address, words};
use crate::producer::bytes::{Bytes, Frame, Packet};
use crate::producer::helpers::{fill, size, status};
use crate::producer::raw;

/// Which way a packet passes an interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    /// As if the interface had received it.
    Ingress,

    /// Out of the interface.
    Egress,
}

impl Direction {
    #[inline(always)]
    pub(in crate::producer) const fn flags(self) -> u64 {
        match self {
            Self::Ingress => 1,
            Self::Egress => 0,
        }
    }
}

/// Where an offset or a change of room starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layer {
    /// The link header, such as the one of Ethernet.
    Link,

    /// The network header, such as the one of IP.
    Network,
}

/// What a store does about the checksum that the device computed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Checksum {
    /// Leave it. Right if other calls replace a checksum in the packet.
    Keep,

    /// Adapt it to the new bytes.
    Update,
}

/// What a TCP or UDP checksum covers at the place of a change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Covered {
    /// An IPv4 address or another part of the pseudo header. Also call
    /// [`SkBuff::replace_ip_checksum`] for the address.
    Ip4,

    /// An IPv6 address or another part of the pseudo header. Linux before
    /// 6.16 answers -22 (`EINVAL`).
    Ip6,

    /// A port or another part of the segment itself.
    Segment,
}

/// The first bytes of a field, as the checksum helpers take them.
#[inline(always)]
const fn word<const N: usize>(bytes: [u8; N]) -> u64 {
    if N == 2 {
        u16::from_ne_bytes([bytes[0], bytes[1]]) as u64
    } else {
        u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64
    }
}

/// A field of up to 16 bytes with zeros after it.
#[allow(clippy::cast_possible_truncation)]
#[inline(always)]
fn padded<const N: usize>(bytes: [u8; N]) -> [u32; 4] {
    if N == 2 {
        [word(bytes) as u32, 0, 0, 0]
    } else {
        words(&bytes)
    }
}

/// Every change of a packet can move its bytes. Read a value again after one.
/// The offsets start at the first byte that the program sees, which is the
/// link header or, for example at a route, the network header.
///
/// The verifier refuses a program that calls a method which its kind does not
/// have. In Linux 7.3 the traffic control programs have all but `cgroup_id`
/// on ingress, and the others have these:
///
/// | Program | Methods |
/// |---|---|
/// | `socket` | `load`, `load_from`, cookies, `socket_uid` |
/// | `cgroup_ingress`, `cgroup_egress` | The same, `cgroup_id`, `mark_congestion`, `find_tcp`, `find_udp` |
/// | `sk_skb_*` | `load`, `store`, `pull`, `resize`, `grow_front`, `adjust_room`, `socket_cookie`, `socket_uid`, `find_tcp`, `find_udp` |
/// | `flow_dissector` | `load` |
/// | `lwt_in`, `lwt_out`, `lwt_seg6local` | `load`, `pull`, `flow_hash` |
/// | `lwt_xmit` | The same, `store`, `resize`, `grow_front`, checksums, `invalidate_hash`, `clone_to` |
///
/// All but `flow_dissector` have `bytes`.
impl SkBuff<'_> {
    /// View all bytes of the packet, to use offsets that are known only when
    /// the program runs. Only the programs that have [`Self::store`] can
    /// change them. Needs Linux 6.4.
    ///
    /// ```ignore
    /// let port = ctx.bytes(|packet| packet.read::<[u8; 2]>(36));
    /// ```
    ///
    /// The view keeps its size when the program resizes the packet inside of
    /// the closure. Get a new one afterwards.
    ///
    /// # Errors
    ///
    /// Returns what the closure returns.
    #[inline(always)]
    pub fn bytes<R>(&self, body: impl FnOnce(&Bytes<Packet>) -> Result<R, i64>) -> Result<R, i64> {
        // SAFETY: This is the live context.
        unsafe { Bytes::of_context(self.handle(), body) }
    }

    /// View the data that an XDP program left for this packet with
    /// [`XdpFrame::adjust_metadata`]. Only the traffic control programs have
    /// this. Needs Linux 6.18.
    ///
    /// A change of the packet's size inside of the closure can move this data,
    /// and then the view shows other bytes. Get a new one afterwards.
    ///
    /// # Errors
    ///
    /// Returns what the closure returns.
    #[inline(always)]
    pub fn metadata<R>(
        &self,
        body: impl FnOnce(&Bytes<Packet>) -> Result<R, i64>,
    ) -> Result<R, i64> {
        // SAFETY: This is the live context.
        unsafe { Bytes::of_metadata(self.handle(), body) }
    }

    /// Copy a value out of the packet, also from a part that
    /// [`read`](Self::read) does not reach.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn load<T: Plain>(&self, offset: u32) -> Result<T, i64> {
        // SAFETY: The helper writes all of the value or fails.
        unsafe { fill(|to, size| raw::skb_load_bytes(self.handle(), offset, to, size)) }
    }

    /// Copy a value, with an offset from the start of a header. Socket
    /// filters need this to see the headers.
    ///
    /// # Errors
    ///
    /// As for [`Self::load`], and if the packet does not have this header.
    #[inline(always)]
    pub fn load_from<T: Plain>(&self, layer: Layer, offset: u32) -> Result<T, i64> {
        // SAFETY: The helper writes all of the value or fails.
        unsafe {
            fill(|to, size| {
                raw::skb_load_bytes_relative(self.handle(), offset, to, size, layer as u32)
            })
        }
    }

    /// Replace a value in the packet.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn store<T: Plain>(&self, offset: u32, value: &T, checksum: Checksum) -> Result<(), i64> {
        // SAFETY: The helper reads the initialized value.
        status(unsafe {
            raw::skb_store_bytes(
                self.handle(),
                offset,
                (&raw const *value).cast(),
                size::<T>(),
                u64::from(checksum == Checksum::Update),
            )
        })
    }

    /// Make at least `len` bytes directly available to [`read`](Self::read)
    /// and [`write`](Self::write). Zero means all that are in the first part.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn pull(&self, len: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number.
        status(unsafe { raw::skb_pull_data(self.handle(), len) })
    }

    /// Cut off or add bytes at the end, up to this total length. New bytes
    /// are zero.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a length that the
    /// packet or the interface does not permit.
    #[inline(always)]
    pub fn resize(&self, len: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number.
        status(unsafe { raw::skb_change_tail(self.handle(), len, 0) })
    }

    /// Add zero bytes at the front, for example for a link header.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if there is no space.
    #[inline(always)]
    pub fn grow_front(&self, bytes: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number.
        status(unsafe { raw::skb_change_head(self.handle(), bytes, 0) })
    }

    /// Add or, with a negative number, remove bytes after a header, for the
    /// headers of a tunnel. `flags` are the `BPF_F_ADJ_ROOM_*` bits of
    /// `linux/bpf.h` that describe them.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a size or protocol that
    /// it does not support.
    #[inline(always)]
    pub fn adjust_room(&self, bytes: i32, after: Layer, flags: u64) -> Result<(), i64> {
        let mode = match after {
            Layer::Network => 0,
            Layer::Link => 1,
        };

        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::skb_adjust_room(self.handle(), bytes, mode, flags) })
    }

    /// Correct the checksum in an IPv4 header after a change of two or four
    /// bytes. `offset` is that of the checksum in the packet.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn replace_ip_checksum<const N: usize>(
        &self,
        offset: u32,
        old: [u8; N],
        new: [u8; N],
    ) -> Result<(), i64> {
        const { assert!(N == 2 || N == 4, "give two or four bytes") };

        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe {
            raw::l3_csum_replace(self.handle(), offset, word(old), word(new), N as u64)
        })
    }

    /// Correct a TCP checksum after a change of two, four or 16 bytes.
    /// `offset` is that of the checksum in the packet.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn replace_tcp_checksum<const N: usize>(
        &self,
        offset: u32,
        old: [u8; N],
        new: [u8; N],
        covered: Covered,
    ) -> Result<(), i64> {
        self.replace_checksum(offset, old, new, covered, 0)
    }

    /// Correct a UDP checksum as in [`Self::replace_tcp_checksum`]. Leaves a
    /// checksum of zero, which means that the sender computed none.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn replace_udp_checksum<const N: usize>(
        &self,
        offset: u32,
        old: [u8; N],
        new: [u8; N],
        covered: Covered,
    ) -> Result<(), i64> {
        self.replace_checksum(offset, old, new, covered, 0x20)
    }

    #[inline(always)]
    fn replace_checksum<const N: usize>(
        &self,
        offset: u32,
        old: [u8; N],
        new: [u8; N],
        covered: Covered,
        flags: u64,
    ) -> Result<(), i64> {
        const { assert!(N == 2 || N == 4 || N == 16, "give two, four or 16 bytes") };
        let flags = match covered {
            Covered::Ip4 => flags | 0x10,
            Covered::Ip6 => flags | 0x90,
            Covered::Segment => flags,
        };

        // A difference has the size zero. It is needed for 16 bytes, and for
        // any part of an IPv6 address, because only then does Linux keep the
        // sum that the device computed. That one does not change, since the
        // address and the checksum are both part of it.
        let (from, to, size) = if N == 16 || covered == Covered::Ip6 {
            let (mut old, mut new) = (padded(old), padded(new));

            // SAFETY: The helper reads the 16 bytes of both arrays.
            let difference =
                unsafe { raw::csum_diff(old.as_mut_ptr(), 16, new.as_mut_ptr(), 16, 0) };
            if difference < 0 {
                return Err(difference);
            }
            (0, difference.cast_unsigned(), 0)
        } else {
            (word(old), word(new), N as u64)
        };

        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::l4_csum_replace(self.handle(), offset, from, to, flags | size) })
    }

    /// Add a VLAN tag. The protocol is `0x8100` or `0x88a8`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if there is no space.
    #[inline(always)]
    pub fn push_vlan(&self, protocol: u16, tag: u16) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::skb_vlan_push(self.handle(), protocol.to_be(), tag) })
    }

    /// Remove the outer VLAN tag.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a malformed packet.
    #[inline(always)]
    pub fn pop_vlan(&self) -> Result<(), i64> {
        // SAFETY: The helper takes the live context.
        status(unsafe { raw::skb_vlan_pop(self.handle()) })
    }

    /// Hash of the addresses and ports. Computes it if none is known yet.
    #[inline(always)]
    #[must_use]
    pub fn flow_hash(&self) -> u32 {
        // SAFETY: The helper takes the live context.
        unsafe { raw::get_hash_recalc(self.handle()) }
    }

    /// Replace the flow hash.
    #[inline(always)]
    pub fn set_hash(&self, hash: u32) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::set_hash(self.handle(), hash) };
    }

    /// Forget the flow hash, for example after a change of a port.
    #[inline(always)]
    pub fn invalidate_hash(&self) {
        // SAFETY: The helper takes the live context.
        unsafe { raw::set_hash_invalid(self.handle()) };
    }

    /// Change for whom the packet is, a `PACKET_*` constant of `packet(7)`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for other than the first
    /// four.
    #[inline(always)]
    pub fn set_packet_type(&self, kind: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::skb_change_type(self.handle(), kind) })
    }

    /// Turn an IPv4 packet into an IPv6 one or back. `ether_type` is the new
    /// protocol, `0x86dd` or `0x0800`. This only makes space. The program
    /// writes the new header.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for another protocol.
    #[inline(always)]
    pub fn change_protocol(&self, ether_type: u16) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::skb_change_proto(self.handle(), ether_type.to_be(), 0) })
    }

    /// Send a copy of the packet to another interface and keep the original.
    ///
    /// # Errors
    ///
    /// Returns the result of the transmission, for example for an interface
    /// that does not exist.
    #[inline(always)]
    pub fn clone_to(&self, ifindex: u32, direction: Direction) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::clone_redirect(self.handle(), ifindex, direction.flags()) })
    }

    /// ID of the cgroup v2 of the socket behind the packet, or zero.
    #[inline(always)]
    #[must_use]
    pub fn cgroup_id(&self) -> u64 {
        // SAFETY: The helper takes the live context.
        unsafe { raw::skb_cgroup_id(self.handle()) }
    }

    /// Number that identifies the socket behind the packet for as long as
    /// the machine runs, or zero without a socket.
    #[inline(always)]
    #[must_use]
    pub fn socket_cookie(&self) -> u64 {
        // SAFETY: The helper takes the live context.
        unsafe { raw::get_socket_cookie(self.handle()) }
    }

    /// User ID of the owner of the socket. Without a socket it is 65534.
    #[inline(always)]
    #[must_use]
    pub fn socket_uid(&self) -> u32 {
        // SAFETY: The helper takes the live context.
        unsafe { raw::get_socket_uid(self.handle()) }
    }

    /// Set the congestion mark in the IP header. Returns false if the sender
    /// did not permit one, or if Linux cannot change the header.
    #[inline(always)]
    #[must_use = "drop the packet if it cannot carry the mark"]
    pub fn mark_congestion(&self) -> bool {
        // SAFETY: The helper takes the live context.
        unsafe { raw::skb_ecn_set_ce(self.handle()) == 1 }
    }

    /// Set when to send the packet, in nanoseconds of the monotonic clock,
    /// for a queueing discipline such as `fq`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for other than IP packets.
    #[inline(always)]
    pub fn deliver_at(&self, monotonic_ns: u64) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::skb_set_tstamp(self.handle(), monotonic_ns, 1) })
    }
}

/// Every change of a packet can move its bytes. Read a value again after one.
impl XdpFrame<'_> {
    /// View all bytes of the packet, to use offsets that are known only when
    /// the program runs. Needs Linux 6.4.
    ///
    /// The view keeps its size when the program resizes the packet inside of
    /// the closure, and reading what is gone fails. Get a new one afterwards.
    ///
    /// # Errors
    ///
    /// Returns what the closure returns.
    #[inline(always)]
    pub fn bytes<R>(&self, body: impl FnOnce(&Bytes<Frame>) -> Result<R, i64>) -> Result<R, i64> {
        // SAFETY: This is the live context.
        unsafe { Bytes::of_frame(self.handle(), body) }
    }

    /// Number of bytes in the packet, also in parts that
    /// [`read`](Self::read) does not reach.
    #[inline(always)]
    #[must_use]
    pub fn packet_len(&self) -> u64 {
        // SAFETY: The helper takes the live context.
        unsafe { raw::xdp_get_buff_len(self.handle()) }
    }

    /// Copy a value out of the packet, also from a part that
    /// [`read`](Self::read) does not reach.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn load<T: Plain>(&self, offset: u32) -> Result<T, i64> {
        // SAFETY: The helper writes all of the value or fails.
        unsafe { fill(|to, size| raw::xdp_load_bytes(self.handle(), offset, to, size)) }
    }

    /// Replace a value in the packet.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the packet is too short.
    #[inline(always)]
    pub fn store<T: Plain>(&self, offset: u32, value: &T) -> Result<(), i64> {
        let value = (&raw const *value).cast_mut().cast();

        // SAFETY: The helper only reads the initialized value.
        status(unsafe { raw::xdp_store_bytes(self.handle(), offset, value, size::<T>()) })
    }

    /// Move the start of the packet. A negative number adds bytes, whose
    /// values the program has to set, and a positive one removes them.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if there is no space.
    #[inline(always)]
    pub fn adjust_front(&self, delta: i32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::xdp_adjust_head(self.handle(), delta) })
    }

    /// Move the end of the packet. A positive number adds zero bytes and a
    /// negative one removes bytes.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if there is no space.
    #[inline(always)]
    pub fn adjust_end(&self, delta: i32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::xdp_adjust_tail(self.handle(), delta) })
    }

    /// Move the start of the metadata before the packet. A negative number
    /// adds bytes, in steps of four, for
    /// [`write_metadata`](Self::write_metadata). A traffic control program
    /// can read them with [`SkBuff::read_metadata`].
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if there is no space or the
    /// driver does not support metadata.
    #[inline(always)]
    pub fn adjust_metadata(&self, delta: i32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::xdp_adjust_meta(self.handle(), delta) })
    }
}

impl SkMessage<'_> {
    /// Let the verdict count for the next `bytes` bytes only, also of later
    /// messages. The program runs again after them, and the number still
    /// holds for the rest of the same message unless the program changes it.
    #[inline(always)]
    pub fn apply(&self, bytes: u32) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::msg_apply_bytes(self.handle(), bytes) };
    }

    /// Hold the data back until `bytes` bytes are there, and then run the
    /// program again.
    ///
    /// Linux 7.3 keeps this number for the later messages of the socket. A
    /// part of fewer bytes, for example after [`apply`](Self::apply), then
    /// waits too.
    #[inline(always)]
    pub fn cork(&self, bytes: u32) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::msg_cork_bytes(self.handle(), bytes) };
    }

    /// Make the bytes from `start` up to `end` directly available to
    /// [`read`](Self::read) and [`write`](Self::write), which then start at
    /// `start`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the message is shorter.
    #[inline(always)]
    pub fn pull(&self, start: u32, end: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::msg_pull_data(self.handle(), start, end, 0) })
    }

    /// Insert `len` bytes at `start`. The program has to set their values,
    /// which are arbitrary until then.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error without memory for them.
    #[inline(always)]
    pub fn insert(&self, start: u32, len: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::msg_push_data(self.handle(), start, len, 0) })
    }

    /// Remove `len` bytes at `start`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the message is shorter.
    #[inline(always)]
    pub fn remove(&self, start: u32, len: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and numbers it checks.
        status(unsafe { raw::msg_pop_data(self.handle(), start, len, 0) })
    }
}

/// Add the verdicts that send a packet elsewhere.
macro_rules! redirects {
    (interface: $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Hand the packet to another interface.
            #[inline(always)]
            pub fn redirect(&self, ifindex: u32, direction: Direction) -> Verdict<$kind> {
                // SAFETY: The helper takes numbers and checks them.
                decided(unsafe { raw::redirect(ifindex, direction.flags()) })
            }
        }
    )*};
    (neighbor: $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Send the packet out of another interface and let Linux fill in
            /// the link header. Without a next hop it looks up the route.
            #[inline(always)]
            pub fn redirect_neighbor(
                &self,
                ifindex: u32,
                next_hop: Option<IpAddr>,
            ) -> Verdict<$kind> {
                let Some(next_hop) = next_hop else {
                    // SAFETY: The helper accepts null with a zero length.
                    return decided(unsafe { raw::redirect_neigh(ifindex, null_mut(), 0, 0) });
                };
                let mut parameters = [0u32; 5];
                match next_hop {
                    IpAddr::V4(address) => {
                        parameters[0] = address.family().into();
                        address.put(&mut parameters[1..]);
                    }
                    IpAddr::V6(address) => {
                        parameters[0] = address.family().into();
                        address.put(&mut parameters[1..]);
                    }
                }

                // SAFETY: The array has the layout of struct bpf_redir_neigh.
                decided(unsafe {
                    raw::redirect_neigh(ifindex, parameters.as_mut_ptr().cast(), 20, 0)
                })
            }
        }
    )*};
    (peer: $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Hand the packet to the other end of a virtual pair, as if that
            /// one had received it in its own network namespace. `ifindex` is
            /// the end in this namespace. Only for packets that arrive.
            #[inline(always)]
            pub fn redirect_peer(&self, ifindex: u32) -> Verdict<$kind> {
                // SAFETY: The helper takes numbers and checks them.
                decided(unsafe { raw::redirect_peer(ifindex, 0) })
            }
        }
    )*};
}

redirects!(interface: TcxIngress TcxEgress Netkit Classifier Action RouteTransmit);
redirects!(neighbor: TcxIngress TcxEgress Netkit Classifier Action);
redirects!(peer: TcxIngress Classifier Action);

impl Context<'_, Xdp> {
    /// Send the packet out of another interface.
    #[inline(always)]
    pub fn redirect(&self, ifindex: u32) -> Verdict<Xdp> {
        // SAFETY: The helper takes numbers and checks them.
        decided(unsafe { raw::redirect(ifindex, 0) })
    }
}

/// The helpers that redirect return what the program should return.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[inline(always)]
pub(in crate::producer) const fn decided<Kind>(code: i64) -> Verdict<Kind> {
    Verdict::from_code(code as u32)
}

/// A question for the routing table (`struct bpf_fib_lookup`).
///
/// ```ignore
/// let query = RouteQuery::new(source, destination, ctx.ingress_ifindex());
/// if let Ok(next) = ctx.route(&query) {
///     let _ = ctx.write(0, &next.destination_mac);
///     let _ = ctx.write(6, &next.source_mac);
///     return ctx.redirect(next.ifindex);
/// }
/// ```
#[derive(Clone, Copy)]
#[repr(C)]
pub struct RouteQuery {
    /// Address family (`AF_INET` or `AF_INET6`).
    family: u8,

    /// Layer-4 protocol number (`IPPROTO_*`), or zero.
    protocol: u8,

    /// Source port in network byte order, or zero.
    source_port: u16,

    /// Destination port in network byte order, or zero.
    destination_port: u16,

    /// Total packet length in bytes, or zero.
    length: u16,

    /// Interface index for ingress or egress routing.
    ifindex: u32,

    /// Type of service or flow info in kernel layout.
    class: u32,

    /// Source IPv4 (first word) or IPv6 address in network byte order.
    source: [u32; 4],

    /// Destination IPv4 (first word) or IPv6 address in network byte order.
    destination: [u32; 4],

    /// Routing table ID or next-hop gateway result.
    table: u32,

    /// Resolved destination and source MAC addresses written by Linux.
    macs: [u8; 12],

    /// Lookup flags passed separately to `bpf_fib_lookup`.
    flags: u32,
}

/// Bytes of the kernel's structure. Our flags follow it.
const QUERY: usize = core::mem::offset_of!(RouteQuery, flags);

const _: () = assert!(QUERY == 64);

impl RouteQuery {
    /// Ask how to forward a packet that arrived on an interface.
    #[inline(always)]
    #[must_use]
    pub fn new<A: Address>(source: A, destination: A, ifindex: u32) -> Self {
        let mut query = Self {
            family: source.family(),
            protocol: 0,
            source_port: 0,
            destination_port: 0,
            length: 0,
            ifindex,
            class: 0,
            source: [0; 4],
            destination: [0; 4],
            table: 0,
            macs: [0; 12],
            flags: 0,
        };
        source.put(&mut query.source);
        destination.put(&mut query.destination);
        query
    }

    /// Ask how a packet that this machine sends leaves through the interface.
    #[inline(always)]
    #[must_use]
    pub const fn output(mut self) -> Self {
        self.flags |= 2;
        self
    }

    /// Do not look for the link addresses, which are zero in the answer. For
    /// `redirect_neighbor`.
    #[inline(always)]
    #[must_use]
    pub const fn without_neighbor(mut self) -> Self {
        self.flags |= 4;
        self
    }

    /// Also use rules for a protocol inside IP and its ports.
    #[inline(always)]
    #[must_use]
    pub const fn ports(mut self, protocol: u8, source: u16, destination: u16) -> Self {
        self.protocol = protocol;
        self.source_port = source.to_be();
        self.destination_port = destination.to_be();
        self
    }

    /// Fail for a packet of this length, IP header included, if it does not
    /// fit through the route.
    #[inline(always)]
    #[must_use]
    pub const fn length(mut self, bytes: u16) -> Self {
        self.length = bytes;
        self
    }
}

/// Where the routing table sends a packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NextHop {
    /// Interface that sends it.
    pub ifindex: u32,

    /// Link address of that interface.
    pub source_mac: [u8; 6],

    /// Link address of the next hop.
    pub destination_mac: [u8; 6],
}

/// Add the questions that both kinds of packet can ask.
macro_rules! questions {
    ($($view:ident)*) => {$(
        impl $view<'_> {
            /// Look up a route.
            ///
            /// # Errors
            ///
            /// Returns a positive `BPF_FIB_LKUP_RET_*` number if the packet
            /// cannot be forwarded, for example 4 without a route, 5 if the
            /// interface does not forward packets and 7 without a known
            /// neighbor. A negative one is a Linux error.
            #[inline(always)]
            pub fn route(&self, query: &RouteQuery) -> Result<NextHop, i64> {
                let mut answer = *query;

                // SAFETY: The query starts with the 64 initialized bytes of
                // the kernel's structure, which the helper changes.
                let code = unsafe {
                    let changed = (&raw mut answer).cast();
                    raw::fib_lookup(self.handle(), changed, QUERY as i32, query.flags)
                };
                status(code)?;
                let [a, b, c, d, e, f, u, v, w, x, y, z] = answer.macs;
                Ok(NextHop {
                    ifindex: answer.ifindex,
                    source_mac: [a, b, c, d, e, f],
                    destination_mac: [u, v, w, x, y, z],
                })
            }

            /// Would the packet fit through an interface after a change of its
            /// length by `delta` bytes?
            ///
            /// The answer can be wrong for a packet in several parts. XDP
            /// counts only the first part. A segment that Linux has yet to
            /// split (`gso_size` is not zero) always fits.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example for an
            /// interface that does not exist.
            #[inline(always)]
            pub fn fits(&self, ifindex: u32, delta: i32) -> Result<bool, i64> {
                // Zero asks about the length of the packet itself.
                let mut length = 0u32;

                // SAFETY: The helper changes the word and checks the numbers.
                let code = unsafe {
                    raw::check_mtu(self.handle(), ifindex, &raw mut length, delta, 0)
                };
                if code < 0 { Err(code) } else { Ok(code == 0) }
            }
        }
    )*};
}

questions!(SkBuff XdpFrame);
