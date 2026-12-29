//! The records that Linux passes to packet and socket programs. The kernel
//! translates every access to one of them, so a field is read and written
//! with one load or store of its declared width.

use core::marker::PhantomData;
use core::net::{Ipv4Addr, Ipv6Addr};

use crate::Plain;

/// How a field is stored in a record.
trait Slot: Sized {
    /// What the program sees.
    type Value;

    /// Read the field.
    ///
    /// # Safety
    ///
    /// The address must be this field of a live record.
    unsafe fn load(field: *const Self) -> Self::Value;

    /// Change the field.
    ///
    /// # Safety
    ///
    /// The address must be this field of a live record. The verifier refuses
    /// a program that stores to a field it cannot change.
    unsafe fn store(field: *mut Self, value: Self::Value);
}

macro_rules! plain_slots {
    ($($ty:ty)*) => {$(
        impl Slot for $ty {
            type Value = Self;

            #[inline(always)]
            unsafe fn load(field: *const Self) -> Self {
                // SAFETY: The caller supplies a live, aligned field.
                unsafe { field.read_volatile() }
            }

            #[inline(always)]
            unsafe fn store(field: *mut Self, value: Self) {
                // SAFETY: As above, and the verifier checks the permission.
                unsafe { field.write_volatile(value) }
            }
        }
    )*};
}

plain_slots!(u8 u16 u32 u64 i32);

/// An IPv4 address in network byte order.
#[repr(transparent)]
struct Ip4(u32);

impl Slot for Ip4 {
    type Value = Ipv4Addr;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> Ipv4Addr {
        // SAFETY: The caller supplies a live, aligned field.
        Ipv4Addr::from_bits(u32::from_be(unsafe {
            (&raw const (*field).0).read_volatile()
        }))
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: Ipv4Addr) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(value.to_bits().to_be()) }
    }
}

/// An IPv6 address in network byte order. Linux accepts single words of it
/// in every record.
#[repr(transparent)]
struct Ip6([u32; 4]);

impl Slot for Ip6 {
    type Value = Ipv6Addr;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> Ipv6Addr {
        let words = field.cast::<u32>();

        // SAFETY: The caller supplies a live field of four aligned words.
        let [a, b, c, d] = unsafe {
            [
                words.read_volatile(),
                words.add(1).read_volatile(),
                words.add(2).read_volatile(),
                words.add(3).read_volatile(),
            ]
        }
        .map(|word| u128::from(u32::from_be(word)));
        Ipv6Addr::from_bits((a << 96) | (b << 64) | (c << 32) | d)
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: Ipv6Addr) {
        let words = field.cast::<u32>();
        let bits = value.to_bits();
        for (index, shift) in [(0, 96), (1, 64), (2, 32), (3, 0)] {
            #[allow(clippy::cast_possible_truncation)]
            let word = ((bits >> shift) as u32).to_be();

            // SAFETY: As above, and the verifier checks the permission.
            unsafe { words.add(index).write_volatile(word) };
        }
    }
}

/// A port in network byte order in the first half of a word.
#[repr(transparent)]
struct Port(u32);

impl Slot for Port {
    type Value = u16;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> u16 {
        // SAFETY: The caller supplies a live, aligned field.
        let word = unsafe { (&raw const (*field).0).read_volatile() };
        #[allow(clippy::cast_possible_truncation)]
        u16::from_be(word as u16)
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: u16) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(u32::from(value.to_be())) }
    }
}

/// A port as a whole word in network byte order.
#[repr(transparent)]
struct WidePort(u32);

impl Slot for WidePort {
    type Value = u16;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> u16 {
        // SAFETY: The caller supplies a live, aligned field.
        let word = unsafe { (&raw const (*field).0).read_volatile() };
        #[allow(clippy::cast_possible_truncation)]
        let port = u32::from_be(word) as u16;
        port
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: u16) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(u32::from(value).to_be()) }
    }
}

/// A port as a half word in network byte order.
#[repr(transparent)]
struct HalfPort(u16);

impl Slot for HalfPort {
    type Value = u16;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> u16 {
        // SAFETY: The caller supplies a live, aligned field.
        u16::from_be(unsafe { (&raw const (*field).0).read_volatile() })
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: u16) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(value.to_be()) }
    }
}

/// A number in network byte order.
#[repr(transparent)]
struct Word(u32);

impl Slot for Word {
    type Value = u32;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> u32 {
        // SAFETY: The caller supplies a live, aligned field.
        u32::from_be(unsafe { (&raw const (*field).0).read_volatile() })
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: u32) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(value.to_be()) }
    }
}

/// Address of a packet byte that the kernel shows as a 32-bit number.
#[repr(transparent)]
struct PacketPointer(u32);

impl Slot for PacketPointer {
    type Value = *const u8;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> *const u8 {
        // SAFETY: The caller supplies a live, aligned field. The verifier
        // turns this load into the full address.
        let address = unsafe { (&raw const (*field).0).read_volatile() };
        address as usize as *const u8
    }

    #[inline(always)]
    unsafe fn store(_: *mut Self, _: *const u8) {}
}

/// A 64-bit pointer. Linux aligns it to eight bytes for every program.
#[repr(C, align(8))]
struct Pointer(*const u8);

impl Slot for Pointer {
    type Value = *const u8;

    #[inline(always)]
    unsafe fn load(field: *const Self) -> *const u8 {
        // SAFETY: The caller supplies a live, aligned field.
        unsafe { (&raw const (*field).0).read_volatile() }
    }

    #[inline(always)]
    unsafe fn store(field: *mut Self, value: *const u8) {
        // SAFETY: As above, and the verifier checks the permission.
        unsafe { (&raw mut (*field).0).write_volatile(value) }
    }
}

/// Declare one record of `linux/bpf.h`: its layout, a view and an accessor
/// for each field.
macro_rules! record {
    ($(#[$doc:meta])* $view:ident($layout:ident) {$(
        $(#[$field_doc:meta])*
        $vis:vis $field:ident $(/ $set:ident)?: $slot:ty $(=> $value:ty)?;
    )*}) => {
        #[repr(C)]
        struct $layout {$($field: $slot),*}

        $(#[$doc])*
        ///
        /// The verifier refuses a program that uses a field its hook does
        /// not have, or changes one that is read-only there.
        #[repr(transparent)]
        pub struct $view<'ctx> {
            /// Address of the live record.
            pointer: *const u8,

            /// The record ends with the invocation.
            life: PhantomData<&'ctx ()>,
        }

        #[allow(clippy::cast_ptr_alignment)]
        impl $view<'_> {
            #[inline(always)]
            const fn record(&self) -> *const $layout {
                self.pointer.cast()
            }

            /// Original pointer for a helper.
            #[inline(always)]
            #[must_use]
            pub const fn as_ptr(&self) -> *const u8 {
                self.pointer
            }

            /// The same pointer, as the helpers declare it.
            #[cfg(any(target_arch = "bpf", doc))]
            #[allow(dead_code)]
            #[inline(always)]
            pub(in crate::producer) const fn handle(&self) -> *mut core::ffi::c_void {
                self.pointer.cast_mut().cast()
            }

            $(
                $(#[$field_doc])*
                #[allow(dead_code)]
                #[inline(always)]
                #[must_use]
                $vis fn $field(&self) -> record!(@value $slot $(, $value)?) {
                    // SAFETY: A view exists only for a live record.
                    unsafe { Slot::load(&raw const (*self.record()).$field) }
                }

                record!(@set $field [$($set)?] [$slot $(, $value)?]);
            )*
        }
    };
    (@set $field:ident [] [$($slot:tt)*]) => {};
    (@set $field:ident [$set:ident] [$($slot:tt)*]) => {
        #[doc = concat!("Change what [`Self::", stringify!($field), "`] returns.")]
        #[inline(always)]
        pub fn $set(&self, value: record!(@value $($slot)*)) {
            // SAFETY: A view exists only for a live record, and the verifier
            // checks that the field can change.
            unsafe { Slot::store((&raw const (*self.record()).$field).cast_mut(), value) }
        }
    };
    (@value $slot:ty) => { $slot };
    (@value $slot:ty, $value:ty) => { $value };
}

/// Largest distance that the verifier follows into a packet.
const REACH: usize = 0xffff;

/// Address of `size` bytes at `offset`, if they end before `end`.
#[inline(always)]
fn window(start: *const u8, end: *const u8, offset: usize, size: usize) -> Option<*const u8> {
    // The verifier also counts the size against the distance.
    if size > REACH || offset > REACH - size {
        return None;
    }
    let from = start.wrapping_add(offset);
    (from.wrapping_add(size) <= end).then_some(from)
}

/// Add bounded access to the bytes between two pointers of a record.
macro_rules! bytes {
    ($view:ident.$read:ident / $write:ident, $start:ident..$end:ident, $what:literal) => {
        impl $view<'_> {
            #[doc = concat!("Copy a value out of ", $what, ", starting at a byte offset.")]
            ///
            /// `None` means that the value does not fit into the part that is
            /// directly available, which can be shorter than the whole.
            ///
            /// Take the value out before you compare it. With
            /// `read(0) == Some([1, 2])` the compiler may look at the bytes
            /// of a missing value, which the verifier refuses.
            #[inline(always)]
            #[must_use]
            pub fn $read<T: Plain>(&self, offset: usize) -> Option<T> {
                let from = window(self.$start(), self.$end(), offset, size_of::<T>())?;

                // SAFETY: The window lies inside memory that is live and
                // initialized for this invocation, and any bytes are a T.
                Some(unsafe { from.cast::<T>().read_unaligned() })
            }

            #[doc = concat!("Replace a value in ", $what, ", starting at a byte offset.")]
            ///
            /// Returns false when it does not fit.
            /// The verifier refuses this for a hook that can only look.
            #[inline(always)]
            #[must_use = "the value may not fit"]
            pub fn $write<T: Plain>(&self, offset: usize, value: &T) -> bool {
                let Some(to) = window(self.$start(), self.$end(), offset, size_of::<T>()) else {
                    return false;
                };

                // SAFETY: The window lies inside memory that is live for this
                // invocation, and the verifier checks that it can change.
                unsafe { to.cast_mut().cast::<T>().write_unaligned(*value) };
                true
            }
        }
    };
}

/// Add the socket that belongs to a record.
macro_rules! socket {
    ($($view:ident.$field:ident: $(#[$doc:meta])* $name:ident;)*) => {$(
        impl<'ctx> $view<'ctx> {
            $(#[$doc])*
            #[inline(always)]
            #[must_use]
            pub fn $name(&self) -> Option<Sock<'ctx>> {
                Sock::new(self.$field())
            }
        }
    )*};
}

record! {
    /// A packet (`struct __sk_buff`).
    SkBuff(SkBuffLayout) {
        /// Number of bytes in this socket buffer at this hook.
        /// Header inclusion depends on the layer and direction.
        pub packet_len: u32;
        /// For whom the packet is, a `PACKET_*` constant of `packet(7)`.
        pub packet_type: u32;
        /// Mark for policy routing and filters, as set by `SO_MARK`.
        pub mark / set_mark: u32;
        /// Transmit queue of a device with several.
        pub queue / set_queue: u32;
        protocol: u32;
        /// Nonzero if the device removed a VLAN tag.
        pub vlan_present: u32;
        /// The VLAN tag that the device removed.
        pub vlan_tag: u32;
        vlan_proto: u32;
        /// Queueing priority.
        pub priority / set_priority: u32;
        /// Interface on which the packet arrived, or zero.
        pub ingress_ifindex: u32;
        /// Interface that handles the packet now.
        pub ifindex: u32;
        /// Index for a traffic control classifier.
        pub tc_index / set_tc_index: u32;
        control: [u32; 5];
        /// Flow hash, or zero if none is known yet.
        pub hash: u32;
        /// Traffic class of a classifier in direct-action mode.
        pub class / set_class: u32;
        data: PacketPointer => *const u8;
        data_end: PacketPointer => *const u8;
        /// Receive queue context for busy polling.
        pub napi: u32;
        /// Address family of the socket, such as `AF_INET`.
        pub family: u32;
        /// Address of the other side.
        pub remote_ip4: Ip4 => Ipv4Addr;
        /// Address of this side.
        pub local_ip4: Ip4 => Ipv4Addr;
        /// Address of the other side.
        pub remote_ip6: Ip6 => Ipv6Addr;
        /// Address of this side.
        pub local_ip6: Ip6 => Ipv6Addr;
        /// Port of the other side.
        pub remote_port: WidePort => u16;
        /// Port of this side.
        pub local_port: u32;
        data_meta: PacketPointer => *const u8;
        flow_keys: Pointer => *const u8;
        /// Delivery or receive time in nanoseconds.
        pub timestamp / set_timestamp: u64;
        /// Bytes on the wire including the headers of all segments.
        pub wire_len: u32;
        /// Number of segments that the packet will be split into.
        pub segments: u32;
        socket_pointer: Pointer => *const u8;
        /// Payload bytes of each segment.
        pub segment_size: u32;
        /// Clock of the timestamp, a `BPF_SKB_*` constant.
        pub timestamp_type: u8;
        padding: [u8; 3];
        /// Receive time that the device recorded.
        pub hardware_timestamp: u64;
    }
}

impl SkBuff<'_> {
    /// Protocol after the link layer, such as `0x0800` for IPv4.
    #[inline(always)]
    #[must_use]
    pub fn ether_type(&self) -> u16 {
        ether_type(self.protocol())
    }

    /// Protocol of the removed VLAN tag, `0x8100` or `0x88a8`.
    #[inline(always)]
    #[must_use]
    pub fn vlan_protocol(&self) -> u16 {
        ether_type(self.vlan_proto())
    }

    /// One of five words for programs that see the same packet later.
    /// Returns zero past the last. Use a constant index.
    #[inline(always)]
    #[must_use]
    pub fn scratch(&self, index: usize) -> u32 {
        if index < 5 {
            self.control_word(index)
        } else {
            0
        }
    }

    #[inline(always)]
    fn control_word(&self, index: usize) -> u32 {
        // SAFETY: A view exists only for a live record and the caller stays
        // below its five words.
        unsafe { self.control_pointer().add(index).read_volatile() }
    }

    #[inline(always)]
    const fn control_pointer(&self) -> *const u32 {
        // SAFETY: The field lies inside the live record.
        unsafe { (&raw const (*self.record()).control).cast() }
    }

    /// Change one of the words of [`Self::scratch`]. Ignores an index past
    /// the last.
    #[inline(always)]
    pub fn set_scratch(&self, index: usize, value: u32) {
        if index < 5 {
            // SAFETY: The index is inside the live field.
            unsafe {
                self.control_pointer()
                    .cast_mut()
                    .add(index)
                    .write_volatile(value);
            };
        }
    }
}

/// Convert a protocol number that Linux widened in network byte order.
#[allow(clippy::cast_possible_truncation)]
#[inline(always)]
const fn ether_type(word: u32) -> u16 {
    u16::from_be(word as u16)
}

record! {
    /// A packet before the network stack (`struct xdp_md`).
    XdpFrame(XdpLayout) {
        data: PacketPointer => *const u8;
        data_end: PacketPointer => *const u8;
        data_meta: PacketPointer => *const u8;
        /// Index of the receiving interface in the packet's network namespace.
        pub ingress_ifindex: u32;
        /// Receive queue of that interface.
        pub queue: u32;
        /// Interface to which a program in a device map entry sends.
        pub egress_ifindex: u32;
    }
}

record! {
    /// Data that a socket sends (`struct sk_msg_md`).
    SkMessage(SkMessageLayout) {
        data: Pointer => *const u8;
        data_end: Pointer => *const u8;
        /// Address family of the socket, such as `AF_INET`.
        pub family: u32;
        /// Address of the other side.
        pub remote_ip4: Ip4 => Ipv4Addr;
        /// Address of this side.
        pub local_ip4: Ip4 => Ipv4Addr;
        /// Address of the other side.
        pub remote_ip6: Ip6 => Ipv6Addr;
        /// Address of this side.
        pub local_ip6: Ip6 => Ipv6Addr;
        /// Port of the other side.
        pub remote_port: WidePort => u16;
        /// Port of this side.
        pub local_port: u32;
        /// Bytes of the whole message.
        pub size: u32;
        socket_pointer: Pointer => *const u8;
    }
}

record! {
    /// A packet for a group of sockets that share a port
    /// (`struct sk_reuseport_md`). Its bytes start at the TCP or UDP header.
    ReusePortPacket(ReusePortLayout) {
        data: Pointer => *const u8;
        data_end: Pointer => *const u8;
        /// Number of bytes, also counting those not directly available.
        pub packet_len: u32;
        protocol: u32;
        /// Protocol inside IP, such as 6 for TCP.
        pub ip_protocol: u32;
        /// Nonzero if the group listens on every address.
        pub any_address: u32;
        /// Hash of both addresses and ports.
        pub hash: u32;
        socket_pointer: Pointer => *const u8;
        migrating_pointer: Pointer => *const u8;
    }
}

impl ReusePortPacket<'_> {
    /// Protocol after the link layer, such as `0x0800` for IPv4.
    #[inline(always)]
    #[must_use]
    pub fn ether_type(&self) -> u16 {
        ether_type(self.protocol())
    }
}

record! {
    /// A socket (`struct bpf_sock`).
    Sock(SockLayout) {
        /// Interface that the socket is bound to, or zero.
        pub device / set_device: u32;
        /// Address family, such as `AF_INET`.
        pub family: u32;
        /// Socket type, such as `SOCK_STREAM`.
        pub kind: u32;
        /// Protocol, such as `IPPROTO_TCP`.
        pub protocol: u32;
        /// Mark of the packets it sends, as set by `SO_MARK`.
        pub mark / set_mark: u32;
        /// Priority of the packets it sends, as set by `SO_PRIORITY`.
        pub priority / set_priority: u32;
        /// Address of this side.
        pub local_ip4: Ip4 => Ipv4Addr;
        /// Address of this side.
        pub local_ip6: Ip6 => Ipv6Addr;
        /// Port of this side.
        pub local_port: u32;
        /// Port of the other side.
        pub remote_port: HalfPort => u16;
        /// Address of the other side.
        pub remote_ip4: Ip4 => Ipv4Addr;
        /// Address of the other side.
        pub remote_ip6: Ip6 => Ipv6Addr;
        /// TCP state, such as 1 for an established connection.
        pub state: u32;
        /// Receive queue of the last packet, or -1.
        pub queue: i32;
    }
}

impl Sock<'_> {
    /// The address of a socket, unless null.
    #[inline(always)]
    pub(super) fn new(pointer: *const u8) -> Option<Self> {
        (!pointer.is_null()).then_some(Self {
            pointer,
            life: PhantomData,
        })
    }
}

record! {
    /// The TCP state of a socket (`struct bpf_tcp_sock`).
    TcpSock(TcpSockLayout) {
        /// Congestion window in segments.
        pub congestion_window: u32;
        /// Smoothed round trip time in eighths of a microsecond.
        pub smoothed_rtt: u32;
        /// Smallest round trip time in microseconds.
        pub minimum_rtt: u32;
        /// Slow start threshold.
        pub slow_start_threshold: u32;
        /// Next sequence number expected.
        pub receive_next: u32;
        /// Next sequence number to send.
        pub send_next: u32;
        /// First unacknowledged sequence number.
        pub unacknowledged: u32;
        /// Effective segment size.
        pub segment_size: u32;
        /// Congestion notification state.
        pub ecn_flags: u32;
        /// Packets delivered in the last rate sample.
        pub rate_delivered: u32;
        /// Microseconds of the last rate sample.
        pub rate_interval: u32;
        /// Packets sent but not acknowledged.
        pub packets_out: u32;
        /// Retransmitted packets in flight.
        pub retransmitted: u32;
        /// Retransmits during the whole connection.
        pub total_retransmits: u32;
        /// Segments received.
        pub segments_in: u32;
        /// Segments received that carried data.
        pub data_segments_in: u32;
        /// Segments sent.
        pub segments_out: u32;
        /// Segments sent that carried data.
        pub data_segments_out: u32;
        /// Packets considered lost.
        pub lost: u32;
        /// Packets acknowledged selectively.
        pub selectively_acknowledged: u32;
        /// Payload bytes received.
        pub bytes_received: u64;
        /// Payload bytes that the other side acknowledged.
        pub bytes_acknowledged: u64;
        /// Duplicates that the other side reported.
        pub reported_duplicates: u32;
        /// Data packets delivered, including retransmits.
        pub delivered: u32;
        /// Data packets delivered with a congestion mark.
        pub delivered_congested: u32;
        /// Timeouts since the last progress.
        pub timeouts: u32;
    }
}

#[cfg(any(target_arch = "bpf", doc))]
impl TcpSock<'_> {
    /// The address of a socket's TCP state, unless null.
    #[inline(always)]
    pub(super) fn new(pointer: *const u8) -> Option<Self> {
        (!pointer.is_null()).then_some(Self {
            pointer,
            life: PhantomData,
        })
    }
}

record! {
    /// The address in a socket call (`struct bpf_sock_addr`). Changing it
    /// changes what the call does or returns.
    SocketCall(SocketCallLayout) {
        /// Address family that the caller passed.
        pub user_family: u32;
        /// The address of the call.
        pub ip4 / set_ip4: Ip4 => Ipv4Addr;
        /// The address of the call.
        pub ip6 / set_ip6: Ip6 => Ipv6Addr;
        /// The port of the call.
        pub port / set_port: Port => u16;
        /// Address family of the socket, such as `AF_INET`.
        pub family: u32;
        /// Socket type, such as `SOCK_STREAM`.
        pub kind: u32;
        /// Protocol, such as `IPPROTO_UDP`.
        pub protocol: u32;
        /// Source address of a datagram.
        pub source_ip4 / set_source_ip4: Ip4 => Ipv4Addr;
        /// Source address of a datagram.
        pub source_ip6 / set_source_ip6: Ip6 => Ipv6Addr;
        socket_pointer: Pointer => *const u8;
    }
}

record! {
    /// A TCP event (`struct bpf_sock_ops`).
    TcpEvent(TcpEventLayout) {
        /// The event, a `BPF_SOCK_OPS_*` constant.
        pub operation: u32;
        arguments: [u32; 4];
        /// Address family, such as `AF_INET`.
        pub family: u32;
        /// Address of the other side.
        pub remote_ip4: Ip4 => Ipv4Addr;
        /// Address of this side.
        pub local_ip4: Ip4 => Ipv4Addr;
        /// Address of the other side.
        pub remote_ip6: Ip6 => Ipv6Addr;
        /// Address of this side.
        pub local_ip6: Ip6 => Ipv6Addr;
        /// Port of the other side.
        pub remote_port: WidePort => u16;
        /// Port of this side.
        pub local_port: u32;
        /// Zero for a connection request, whose TCP fields all read as zero.
        pub full_socket: u32;
        /// Congestion window in segments.
        pub congestion_window: u32;
        /// Smoothed round trip time in eighths of a microsecond.
        pub smoothed_rtt: u32;
        /// Events that the socket reports, `BPF_SOCK_OPS_*_CB_FLAG` bits.
        pub callbacks: u32;
        /// TCP state, such as 1 for an established connection.
        pub state: u32;
        /// Smallest round trip time in microseconds.
        pub minimum_rtt: u32;
        /// Slow start threshold.
        pub slow_start_threshold: u32;
        /// Next sequence number expected.
        pub receive_next: u32;
        /// Next sequence number to send.
        pub send_next: u32;
        /// First unacknowledged sequence number.
        pub unacknowledged: u32;
        /// Effective segment size.
        pub segment_size: u32;
        /// Congestion notification state.
        pub ecn_flags: u32;
        /// Packets delivered in the last rate sample.
        pub rate_delivered: u32;
        /// Microseconds of the last rate sample.
        pub rate_interval: u32;
        /// Packets sent but not acknowledged.
        pub packets_out: u32;
        /// Retransmitted packets in flight.
        pub retransmitted: u32;
        /// Retransmits during the whole connection.
        pub total_retransmits: u32;
        /// Segments received.
        pub segments_in: u32;
        /// Segments received that carried data.
        pub data_segments_in: u32;
        /// Segments sent.
        pub segments_out: u32;
        /// Segments sent that carried data.
        pub data_segments_out: u32;
        /// Packets considered lost.
        pub lost: u32;
        /// Packets acknowledged selectively.
        pub selectively_acknowledged: u32;
        /// Transmit hash of the socket.
        pub transmit_hash / set_transmit_hash: u32;
        /// Payload bytes received.
        pub bytes_received: u64;
        /// Payload bytes that the other side acknowledged.
        pub bytes_acknowledged: u64;
        socket_pointer: Pointer => *const u8;
        header: Pointer => *const u8;
        header_end: Pointer => *const u8;
        /// Bytes of the whole packet, headers included.
        pub packet_len: u32;
        /// Flags of the TCP header.
        pub tcp_flags: u32;
        /// Receive time that the device recorded.
        pub hardware_timestamp: u64;
    }
}

impl TcpEvent<'_> {
    /// One of the event's four arguments. Returns zero past the last.
    /// Use a constant index.
    #[inline(always)]
    #[must_use]
    pub fn argument(&self, index: usize) -> u32 {
        if index >= 4 {
            return 0;
        }

        // SAFETY: The index is inside this field of the live record.
        unsafe {
            (&raw const (*self.record()).arguments)
                .cast::<u32>()
                .add(index)
                .read_volatile()
        }
    }

    /// Answer an event that asks for a value, such as an initial window.
    #[inline(always)]
    pub fn reply(&self, value: u32) {
        // SAFETY: The reply is the first word of this field in the live
        // record, which every program of this family can change.
        unsafe {
            (&raw const (*self.record()).arguments)
                .cast_mut()
                .cast::<u32>()
                .write_volatile(value);
        }
    }
}

record! {
    /// Access to a device node (`struct bpf_cgroup_dev_ctx`).
    DeviceAccess(DeviceLayout) {
        access: u32;
        /// Major number.
        pub major: u32;
        /// Minor number.
        pub minor: u32;
    }
}

impl DeviceAccess<'_> {
    /// Is it a character device? Otherwise it is a block device.
    #[inline(always)]
    #[must_use]
    pub fn is_character(&self) -> bool {
        self.access() & 0xffff == 2
    }

    /// Does the call create the node with `mknod`?
    #[inline(always)]
    #[must_use]
    pub fn creates(&self) -> bool {
        self.access() & (1 << 16) != 0
    }

    /// Does the call want to read?
    #[inline(always)]
    #[must_use]
    pub fn reads(&self) -> bool {
        self.access() & (2 << 16) != 0
    }

    /// Does the call want to write?
    #[inline(always)]
    #[must_use]
    pub fn writes(&self) -> bool {
        self.access() & (4 << 16) != 0
    }
}

record! {
    /// Access to a file under `/proc/sys` (`struct bpf_sysctl`).
    SysctlAccess(SysctlLayout) {
        write: u32;
        /// Position in the file.
        pub position / set_position: u32;
    }
}

impl SysctlAccess<'_> {
    /// Does the call write? Otherwise it reads.
    #[inline(always)]
    #[must_use]
    pub fn writes(&self) -> bool {
        self.write() != 0
    }
}

record! {
    /// A `getsockopt` or `setsockopt` call (`struct bpf_sockopt`).
    SocketOption(SocketOptionLayout) {
        socket_pointer: Pointer => *const u8;
        value: Pointer => *const u8;
        value_end: Pointer => *const u8;
        /// Protocol level, such as `SOL_SOCKET`.
        pub level / set_level: i32;
        /// Option, such as `SO_KEEPALIVE`.
        pub option / set_option: i32;
        /// Length of the value.
        pub value_len / set_value_len: i32;
        /// Result of `getsockopt`, zero or a negative error.
        pub result / set_result: i32;
    }
}

record! {
    /// A connection or datagram that needs a socket (`struct bpf_sk_lookup`).
    Lookup(LookupLayout) {
        socket_pointer: Pointer => *const u8;
        /// Address family, such as `AF_INET`.
        pub family: u32;
        /// Protocol, such as `IPPROTO_TCP`.
        pub protocol: u32;
        /// Address of the other side.
        pub remote_ip4: Ip4 => Ipv4Addr;
        /// Address of the other side.
        pub remote_ip6: Ip6 => Ipv6Addr;
        /// Port of the other side.
        pub remote_port: HalfPort => u16;
        /// Address that the packet was sent to.
        pub local_ip4: Ip4 => Ipv4Addr;
        /// Address that the packet was sent to.
        pub local_ip6: Ip6 => Ipv6Addr;
        /// Port that the packet was sent to.
        pub local_port: u32;
        /// Interface on which the packet arrived.
        pub ingress_ifindex: u32;
    }
}

bytes!(SkBuff.read / write, data..data_end, "the packet");
bytes!(
    SkBuff.read_metadata / write_metadata,
    data_meta..data,
    "the bytes that an XDP program left before the packet"
);
bytes!(XdpFrame.read / write, data..data_end, "the packet");
bytes!(
    XdpFrame.read_metadata / write_metadata,
    data_meta..data,
    "the bytes before the packet"
);
bytes!(SkMessage.read / write, data..data_end, "the message");
bytes!(ReusePortPacket.read / write, data..data_end, "the packet");
bytes!(TcpEvent.read / write, header..header_end, "the TCP header");
bytes!(
    SocketOption.read / write,
    value..value_end,
    "the option's value"
);

record! {
    /// What a flow dissector finds in the headers (`struct bpf_flow_keys`).
    FlowKeys(FlowKeysLayout) {
        /// Offset of the network header.
        pub network_offset / set_network_offset: u16;
        /// Offset of the transport header.
        pub transport_offset / set_transport_offset: u16;
        /// Which of the addresses are valid, `0x0800` for IPv4 or `0x86dd`
        /// for IPv6.
        pub address_type / set_address_type: u16;
        /// Nonzero for a fragment.
        pub fragment / set_fragment: u8;
        /// Nonzero for the first fragment.
        pub first_fragment / set_first_fragment: u8;
        /// Nonzero for a packet inside a tunnel.
        pub encapsulated / set_encapsulated: u8;
        /// Protocol inside IP, such as 6 for TCP.
        pub ip_protocol / set_ip_protocol: u8;
        /// Protocol after the link layer, such as `0x0800` for IPv4.
        pub ether_type / set_ether_type: HalfPort => u16;
        /// Source port.
        pub source_port / set_source_port: HalfPort => u16;
        /// Destination port.
        pub destination_port / set_destination_port: HalfPort => u16;
        addresses: [u32; 8];
        /// How to dissect, `BPF_FLOW_DISSECTOR_F_*` bits.
        pub flags: u32;
        /// Flow label of IPv6, 20 bits wide. Zero until the program sets
        /// it.
        pub flow_label / set_flow_label: Word => u32;
    }
}

impl FlowKeys<'_> {
    #[inline(always)]
    const fn address<T>(&self, words: usize) -> *mut T {
        // SAFETY: Every caller stays inside the eight words of this field.
        unsafe {
            (&raw const (*self.record()).addresses)
                .cast::<u32>()
                .add(words)
                .cast_mut()
                .cast()
        }
    }

    /// Store the addresses of an IPv4 packet.
    #[inline(always)]
    pub fn set_ip4(&self, source: Ipv4Addr, destination: Ipv4Addr) {
        // SAFETY: Both addresses are single words of the live field.
        unsafe {
            Ip4::store(self.address(0), source);
            Ip4::store(self.address(1), destination);
        }
    }

    /// Store the addresses of an IPv6 packet.
    #[inline(always)]
    pub fn set_ip6(&self, source: Ipv6Addr, destination: Ipv6Addr) {
        // SAFETY: The two addresses are the eight words of the live field.
        unsafe {
            Ip6::store(self.address(0), source);
            Ip6::store(self.address(4), destination);
        }
    }
}

impl<'ctx> SkBuff<'ctx> {
    /// Where a flow dissector stores its result.
    #[inline(always)]
    #[must_use]
    pub(super) fn keys(&self) -> FlowKeys<'ctx> {
        FlowKeys {
            pointer: self.flow_keys(),
            life: PhantomData,
        }
    }
}

socket! {
    SkBuff.socket_pointer:
        /// The socket that sends or receives the packet, if known. Linux
        /// refuses to read its kind, protocol, mark and priority here.
        socket;
    SkMessage.socket_pointer:
        /// The sending socket.
        socket;
    ReusePortPacket.socket_pointer:
        /// One socket of the group.
        socket;
    ReusePortPacket.migrating_pointer:
        /// The socket that needs a new listener, during a migration. Linux
        /// refuses to read its kind, protocol, mark and priority here.
        migrating;
    SocketCall.socket_pointer:
        /// The socket of the call.
        socket;
    TcpEvent.socket_pointer:
        /// The connection.
        socket;
    SocketOption.socket_pointer:
        /// The socket of the call.
        socket;
    Lookup.socket_pointer:
        /// The socket that a program chose so far.
        socket;
}

// Arrays have accessors of their own above. The macro still names their type.
macro_rules! array_slots {
    ($($ty:ty)*) => {$(
        impl Slot for $ty {
            type Value = Self;

            unsafe fn load(field: *const Self) -> Self {
                // SAFETY: The caller supplies a live, aligned field.
                unsafe { field.read_volatile() }
            }

            unsafe fn store(_: *mut Self, _: Self) {}
        }
    )*};
}

array_slots!([u32; 8] [u32; 5] [u32; 4] [u8; 3]);

#[cfg(test)]
mod tests {
    use core::mem::offset_of;

    use super::*;

    #[test]
    fn fields_have_the_offsets_of_the_kernel_header() {
        // Computed with offsetof from linux/bpf.h.
        for (found, expected) in [
            (offset_of!(SkBuffLayout, data), 76),
            (offset_of!(SkBuffLayout, remote_ip6), 100),
            (offset_of!(SkBuffLayout, flow_keys), 144),
            (offset_of!(SkBuffLayout, socket_pointer), 168),
            (offset_of!(SkBuffLayout, timestamp_type), 180),
            (offset_of!(SkBuffLayout, hardware_timestamp), 184),
            (size_of::<SkBuffLayout>(), 192),
            (size_of::<XdpLayout>(), 24),
            (offset_of!(FlowKeysLayout, addresses), 16),
            (offset_of!(FlowKeysLayout, flow_label), 52),
            (size_of::<FlowKeysLayout>(), 56),
            (offset_of!(SkMessageLayout, size), 68),
            (size_of::<SkMessageLayout>(), 80),
            (offset_of!(ReusePortLayout, socket_pointer), 40),
            (size_of::<ReusePortLayout>(), 56),
            (offset_of!(SockLayout, remote_port), 48),
            (offset_of!(SockLayout, remote_ip4), 52),
            (size_of::<SockLayout>(), 80),
            (offset_of!(TcpSockLayout, bytes_received), 80),
            (size_of::<TcpSockLayout>(), 112),
            (offset_of!(SocketCallLayout, socket_pointer), 64),
            (size_of::<SocketCallLayout>(), 72),
            (offset_of!(TcpEventLayout, bytes_received), 168),
            (offset_of!(TcpEventLayout, socket_pointer), 184),
            (offset_of!(TcpEventLayout, hardware_timestamp), 216),
            (size_of::<TcpEventLayout>(), 224),
            (offset_of!(SocketOptionLayout, result), 36),
            (size_of::<SocketOptionLayout>(), 40),
            (offset_of!(LookupLayout, local_ip4), 40),
            (size_of::<LookupLayout>(), 72),
        ] {
            assert_eq!(found, expected);
        }
    }

    #[test]
    fn addresses_and_ports_convert_from_network_order_and_back() {
        let mut layout = [0u32; 18];
        let call = SocketCall {
            pointer: layout.as_mut_ptr().cast_const().cast(),
            life: PhantomData,
        };
        call.set_ip4(Ipv4Addr::new(127, 0, 0, 2));
        call.set_ip6(Ipv6Addr::LOCALHOST);
        call.set_port(80);
        assert_eq!(call.ip4(), Ipv4Addr::new(127, 0, 0, 2));
        assert_eq!(call.ip6(), Ipv6Addr::LOCALHOST);
        assert_eq!(call.port(), 80);
        assert_eq!(layout[1].to_ne_bytes(), [127, 0, 0, 2]);
        assert_eq!(layout[5].to_ne_bytes(), [0, 0, 0, 1]);
        assert_eq!(layout[6].to_ne_bytes(), [0, 80, 0, 0]);
    }

    #[test]
    fn a_window_ends_inside_the_available_bytes() {
        let bytes = [1u8, 2, 3, 4];
        let range = bytes.as_ptr_range();
        let at = |offset, size| window(range.start, range.end, offset, size).is_some();
        assert!(at(0, 4) && at(2, 2) && at(4, 0));
        assert!(!at(1, 4) && !at(REACH + 1, 0) && !at(0, REACH + 1));
    }
}
