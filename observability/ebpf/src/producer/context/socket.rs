//! Find sockets, and read and change their state.

use core::ffi::c_void;
use core::ops::Deref;

use super::{
    CgroupSock, Context, SkBuff, SkMessage, Sock, SocketCall, SocketLookup, SocketOption,
    StructOps, TcpEvent, TcpSock, XdpFrame,
};
use crate::Plain;
use crate::producer::address::Address;
use crate::producer::helpers::{fill, size, status};
use crate::producer::raw;

/// A socket that a program looked up. Dropping it gives it back to Linux,
/// and the verifier refuses a program that keeps one.
pub struct HeldSock<'ctx>(Sock<'ctx>);

impl HeldSock<'_> {
    /// A socket that a helper returned, unless null.
    ///
    /// # Safety
    ///
    /// The program must have to release the socket.
    #[inline(always)]
    pub(in crate::producer) unsafe fn new(socket: *mut c_void) -> Option<Self> {
        Sock::new(socket.cast()).map(Self)
    }
}

impl<'ctx> Deref for HeldSock<'ctx> {
    type Target = Sock<'ctx>;

    #[inline(always)]
    fn deref(&self) -> &Sock<'ctx> {
        &self.0
    }
}

impl Drop for HeldSock<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: Only a successful lookup makes this value, and this is the
        // only place that ends its reference.
        unsafe { raw::sk_release(self.0.handle()) };
    }
}

/// Both ends of a flow (`struct bpf_sock_tuple`).
#[repr(C)]
struct Tuple<Words> {
    /// Source IPv4 or IPv6 address words in network byte order.
    source: Words,

    /// Destination IPv4 or IPv6 address words in network byte order.
    destination: Words,

    /// Source port in network byte order.
    source_port: u16,

    /// Destination port in network byte order.
    destination_port: u16,
}

impl<Words> Tuple<Words> {
    #[inline(always)]
    fn new<A: Address<Words = Words>>(source: (A, u16), destination: (A, u16)) -> Self {
        Self {
            source: source.0.words(),
            destination: destination.0.words(),
            source_port: source.1.to_be(),
            destination_port: destination.1.to_be(),
        }
    }
}

/// The program's own network namespace, as a lookup takes it.
const HERE: u64 = u64::MAX;

macro_rules! lookups {
    ($($view:ident)*) => {$(
        impl<'ctx> $view<'ctx> {
            /// Find the TCP socket for a packet with these addresses and
            /// ports, in the network namespace of the packet. Finds a
            /// listening socket if there is no connection.
            #[inline(always)]
            #[must_use]
            pub fn find_tcp<A: Address>(
                &self,
                source: (A, u16),
                destination: (A, u16),
            ) -> Option<HeldSock<'ctx>> {
                let mut tuple = Tuple::new(source, destination);
                let size = size::<Tuple<A::Words>>();

                // SAFETY: The helper takes the live context and reads the
                // initialized tuple, whose size names the address family.
                let socket = unsafe {
                    raw::sk_lookup_tcp(self.handle(), (&raw mut tuple).cast(), size, HERE, 0)
                };
                Sock::new(socket.cast()).map(HeldSock)
            }

            /// Find the UDP socket for a packet with these addresses and
            /// ports, in the network namespace of the packet.
            #[inline(always)]
            #[must_use]
            pub fn find_udp<A: Address>(
                &self,
                source: (A, u16),
                destination: (A, u16),
            ) -> Option<HeldSock<'ctx>> {
                let mut tuple = Tuple::new(source, destination);
                let size = size::<Tuple<A::Words>>();

                // SAFETY: As for `find_tcp`.
                let socket = unsafe {
                    raw::sk_lookup_udp(self.handle(), (&raw mut tuple).cast(), size, HERE, 0)
                };
                Sock::new(socket.cast()).map(HeldSock)
            }
        }
    )*};
}

lookups!(SkBuff XdpFrame SocketCall);

impl SkBuff<'_> {
    /// Deliver the packet to this socket. Only for packets that arrive, and
    /// the program still has to accept the packet.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for a socket
    /// that is not in the packet's network namespace.
    #[inline(always)]
    pub fn assign(&self, socket: &Sock<'_>) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a live socket.
        status(unsafe { raw::sk_assign(self.handle(), socket.handle(), 0) })
    }
}

impl Context<'_, SocketLookup> {
    /// Give the flow to this socket. The program still has to return
    /// `ctx.pass()`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for a socket
    /// that does not listen or has another address family.
    #[inline(always)]
    pub fn assign(&self, socket: &Sock<'_>) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a live socket.
        status(unsafe { raw::sk_assign(self.handle(), socket.handle(), 0) })
    }
}

/// Linux allows these only in traffic control programs and in
/// `cgroup_ingress` and `cgroup_egress`, and [`Sock::tcp`] also in `sockops`.
impl Sock<'_> {
    /// All fields of the socket, for one that comes from a packet. `None`
    /// for a connection request and for a closed connection that waits.
    #[inline(always)]
    #[must_use]
    pub fn full(&self) -> Option<Sock<'_>> {
        // SAFETY: The helper takes a live socket. The result lives as long.
        Sock::new(unsafe { raw::sk_fullsock(self.handle()) }.cast())
    }

    /// The TCP state, if this is a TCP connection.
    #[inline(always)]
    #[must_use]
    pub fn tcp(&self) -> Option<TcpSock<'_>> {
        // SAFETY: The helper takes a live socket. The result lives as long.
        TcpSock::new(unsafe { raw::tcp_sock(self.handle()) }.cast())
    }

    /// The listening socket itself, or the one behind a connection request.
    /// `None` for an established connection.
    #[inline(always)]
    #[must_use]
    pub fn listener(&self) -> Option<Sock<'_>> {
        // SAFETY: The helper takes a live socket. The result lives as long.
        Sock::new(unsafe { raw::get_listener_sock(self.handle()) }.cast())
    }

    /// ID of the cgroup v2 in which the socket was created. Only
    /// `cgroup_ingress` and `cgroup_egress` programs can ask for it.
    #[inline(always)]
    #[must_use]
    pub fn cgroup_id(&self) -> u64 {
        // SAFETY: The helper takes a live socket.
        unsafe { raw::sk_cgroup_id(self.handle()) }
    }
}

/// Add an identification of the socket behind a context.
macro_rules! cookies {
    (socket: $($view:ty)*) => {$(
        impl $view {
            /// Number that identifies the socket for as long as the machine
            /// runs.
            #[inline(always)]
            #[must_use]
            pub fn socket_cookie(&self) -> u64 {
                // SAFETY: The helper takes the live context.
                unsafe { raw::get_socket_cookie(self.as_ptr().cast_mut().cast()) }
            }
        }
    )*};
    (network: $($view:ty)*) => {$(
        impl $view {
            /// Number that identifies the network namespace of the socket for
            /// as long as the machine runs. Without a socket, as for a packet
            /// that arrives, it is the one of the first namespace.
            #[inline(always)]
            #[must_use]
            pub fn network_cookie(&self) -> u64 {
                // SAFETY: The helper takes the live context.
                unsafe { raw::get_netns_cookie(self.as_ptr().cast_mut().cast()) }
            }
        }
    )*};
}

cookies!(socket: SocketCall<'_> TcpEvent<'_> Context<'_, CgroupSock>);
cookies!(network: SkBuff<'_> SkMessage<'_> SocketCall<'_> SocketOption<'_> TcpEvent<'_>);
cookies!(network: Context<'_, CgroupSock>);

macro_rules! options {
    ($($view:ident)*) => {$(
        impl $view<'_> {
            /// Read an option as `getsockopt` does. Level 6 and option 13,
            /// for example, fill a `[u8; 16]` with the name of the
            /// congestion algorithm. Linux supports only some options here.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error.
            #[inline(always)]
            pub fn socket_option<T: Plain>(&self, level: i32, option: i32) -> Result<T, i64> {
                // SAFETY: The helper writes all bytes, with zeros after a
                // shorter value or an error.
                unsafe {
                    fill(|to, size| {
                        raw::getsockopt(self.handle(), level, option, to, size as i32)
                    })
                }
            }

            /// Change an option as `setsockopt` does. Linux supports only
            /// some of them here.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error.
            #[inline(always)]
            pub fn set_socket_option<T: Plain>(
                &self,
                level: i32,
                option: i32,
                value: &T,
            ) -> Result<(), i64> {
                let value = (&raw const *value).cast_mut().cast::<c_void>();

                // SAFETY: The helper only reads the initialized value.
                status(unsafe {
                    raw::setsockopt(self.handle(), level, option, value, size::<T>() as i32)
                })
            }
        }
    )*};
}

options!(SocketCall TcpEvent);

impl SocketCall<'_> {
    /// Choose the address from which a connection starts, in a
    /// `cgroup_connect4` or `cgroup_connect6` program. Port zero lets Linux
    /// choose one.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for an address
    /// that this machine does not have.
    #[inline(always)]
    pub fn bind<A: Address>(&self, source: (A, u16)) -> Result<(), i64> {
        // struct sockaddr_in, or struct sockaddr_in6, which has a word between
        // the port and the address.
        let mut name = [0u32; 7];
        let family = u16::from(source.0.family()).to_ne_bytes();
        let port = source.1.to_be_bytes();
        name[0] = u32::from_ne_bytes([family[0], family[1], port[0], port[1]]);
        let size = if size_of::<A::Words>() == 4 {
            source.0.put(&mut name[1..]);
            16
        } else {
            source.0.put(&mut name[2..]);
            28
        };

        // SAFETY: The helper takes the live context and an initialized name.
        status(unsafe { raw::bind(self.handle(), name.as_mut_ptr().cast(), size) })
    }
}

impl TcpEvent<'_> {
    /// Choose which events the socket reports, `BPF_SOCK_OPS_*_CB_FLAG` bits.
    /// Read the current ones with [`Self::callbacks`].
    ///
    /// # Errors
    ///
    /// Returns the bits that Linux does not know, or its negative error for a
    /// connection request.
    #[inline(always)]
    pub fn set_callbacks(&self, bits: u8) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and a number it checks.
        status(unsafe { raw::sock_ops_cb_flags_set(self.handle(), i32::from(bits)) })
    }
}

/// Options in the header of a TCP packet, for the programs that Linux lets
/// change them.
macro_rules! header_options {
    ($program:ty, $read:literal, $reserve:literal, $store:literal) => {
        impl $program {
            #[doc = $read]
            ///
            /// The value has the option's kind first, then its length and its data.
            /// The rest is zero. The experimental kinds 253 and 254 are not supported, because
            /// Linux also wants the magic number that follows them.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example without this
            /// option or if it is longer than `N` bytes.
            #[inline(always)]
            pub fn header_option<const N: usize>(&self, kind: u8) -> Result<[u8; N], i64> {
                const { assert!(N >= 2, "an option starts with its kind and length") };
                let mut option = [0; N];
                option[0] = kind;

                // SAFETY: The helper takes the live context and an initialized
                // buffer, which it changes.
                let len = unsafe {
                    raw::load_hdr_opt(
                        self.handle(),
                        option.as_mut_ptr().cast(),
                        size::<[u8; N]>(),
                        0,
                    )
                };
                if len < 0 { Err(len) } else { Ok(option) }
            }

            #[doc = $reserve]
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error if the header is full.
            #[inline(always)]
            pub fn reserve_option(&self, bytes: u32) -> Result<(), i64> {
                // SAFETY: The helper takes the live context and a number it checks.
                status(unsafe { raw::reserve_hdr_opt(self.handle(), bytes, 0) })
            }

            #[doc = $store]
            ///
            /// Its first byte is its kind and the second its length.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example for an option
            /// that is there already.
            #[inline(always)]
            pub fn store_option<const N: usize>(&self, option: &[u8; N]) -> Result<(), i64> {
                const { assert!(N >= 2, "an option starts with its kind and length") };

                // SAFETY: The helper takes the live context and reads the array.
                status(unsafe {
                    raw::store_hdr_opt(self.handle(), option.as_ptr().cast(), size::<[u8; N]>(), 0)
                })
            }
        }
    };
}

header_options!(
    TcpEvent<'_>,
    "Copy a TCP option of the packet that caused the event.",
    "Ask for space in the header, when the event is `BPF_SOCK_OPS_HDR_OPT_LEN_CB`.",
    "Write an option into the reserved space, when the event is `BPF_SOCK_OPS_WRITE_HDR_OPT_CB`."
);
header_options!(
    Context<'_, StructOps>,
    "Copy a TCP option of the packet, in `parse_hdr` and `write_hdr_opt` of `bpf_tcp_ops`.",
    "Ask for space in the header, in `hdr_opt_len` of `bpf_tcp_ops`. An option needs two bytes or more.",
    "Write an option into the reserved space, in `write_hdr_opt` of `bpf_tcp_ops`."
);
