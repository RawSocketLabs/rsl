//! Pass data between sockets and choose one for a packet.

use core::ffi::c_void;

use super::access::{input, map};
use super::{ReusePortSockets, SocketHash, SocketMap};
use crate::Plain;
use crate::maps::Update;
use crate::producer::context::{
    Context, Direction, HeldSock, ReusePort, SocketReceive, SocketSend, TcpEvent, Verdict, decided,
};
use crate::producer::helpers::status;
use crate::producer::raw;

mod sealed {
    use super::{Context, c_void};

    /// The two helpers of one program type.
    pub trait Sealed: Sized {
        unsafe fn by_index(ctx: &Context<'_, Self>, map: *mut c_void, key: u32, flags: u64) -> i64;
        unsafe fn by_key(
            ctx: &Context<'_, Self>,
            map: *mut c_void,
            key: *mut c_void,
            flags: u64,
        ) -> i64;
    }
}

/// A program that can pass data to another socket: [`SocketSend`] or
/// [`SocketReceive`].
pub trait Passes: sealed::Sealed {}

macro_rules! passes {
    ($($kind:ident, $by_index:ident, $by_key:ident;)*) => {$(
        impl sealed::Sealed for $kind {
            #[inline(always)]
            unsafe fn by_index(
                ctx: &Context<'_, Self>,
                map: *mut c_void,
                key: u32,
                flags: u64,
            ) -> i64 {
                // SAFETY: The caller passes a map of sockets. The context is
                // live.
                unsafe { raw::$by_index(ctx.handle(), map, key, flags) }
            }

            #[inline(always)]
            unsafe fn by_key(
                ctx: &Context<'_, Self>,
                map: *mut c_void,
                key: *mut c_void,
                flags: u64,
            ) -> i64 {
                // SAFETY: As above, with an initialized key for this map.
                unsafe { raw::$by_key(ctx.handle(), map, key, flags) }
            }
        }

        impl Passes for $kind {}
    )*};
}

passes! {
    SocketSend, msg_redirect_map, msg_redirect_hash;
    SocketReceive, sk_redirect_map, sk_redirect_hash;
}

macro_rules! shared {
    (($($generic:tt)*) $name:ty, $key:ident: $ty:ty, $address:expr, $update:ident) => {
        impl<$($generic)*> $name {
            /// Take the socket of this event into the map. Useful when a
            /// connection is established.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example if the
            /// mode does not allow it.
            #[inline(always)]
            pub fn insert(
                &'static self,
                event: &TcpEvent<'_>,
                $key: $ty,
                mode: Update,
            ) -> Result<(), i64> {
                // SAFETY: The helper takes the live context and reads an
                // initialized key.
                status(unsafe {
                    raw::$update(event.handle(), map(self), input($address), mode as u64)
                })
            }

            /// Remove a socket. Linux allows this in `sockops`, `sk_lookup`
            /// and `sk_reuseport` programs. A closed socket leaves by itself.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example without
            /// such a socket.
            #[inline(always)]
            pub fn delete(&'static self, $key: $ty) -> Result<(), i64> {
                // SAFETY: The helper reads an initialized key.
                status(unsafe {
                    raw::map_delete_elem(map(self), input($address))
                })
            }

            /// The socket in the map, for example for
            /// [`Context::assign`](Context#method.assign).
            #[inline(always)]
            #[must_use]
            pub fn get(&'static self, $key: $ty) -> Option<HeldSock<'static>> {
                // SAFETY: The helper reads an initialized key, and returns a
                // socket that this program has to release, or null.
                unsafe {
                    HeldSock::new(raw::map_lookup_elem(map(self), input($address)))
                }
            }

            /// Choose this socket of the group for the packet. The program
            /// still has to return `ctx.pass()`.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example for a
            /// socket that does not belong to the group.
            #[inline(always)]
            pub fn select(
                &'static self,
                packet: &Context<'_, ReusePort>,
                $key: $ty,
            ) -> Result<(), i64> {
                // SAFETY: The helper takes the live context and reads an
                // initialized key.
                status(unsafe {
                    raw::sk_select_reuseport(
                        packet.handle(),
                        map(self),
                        input($address),
                        0,
                    )
                })
            }
        }
    };
}

shared!(() SocketMap, index: u32, &index, sock_map_update);
shared!((K: Plain) SocketHash<K>, key: &K, key, sock_hash_update);

impl SocketMap {
    /// Pass the data to the socket at this index: out of it with
    /// [`Direction::Egress`], or to the application that reads from it with
    /// [`Direction::Ingress`]. Without such a socket the data is dropped.
    #[inline(always)]
    pub fn redirect<Kind: Passes>(
        &'static self,
        data: &Context<'_, Kind>,
        index: u32,
        direction: Direction,
    ) -> Verdict<Kind> {
        // SAFETY: This is a map of sockets.
        decided(unsafe { Kind::by_index(data, map(self), index, direction.flags()) })
    }
}

impl<K: Plain> SocketHash<K> {
    /// Pass the data to the socket with this key, as
    /// [`SocketMap::redirect`] does.
    #[inline(always)]
    pub fn redirect<Kind: Passes>(
        &'static self,
        data: &Context<'_, Kind>,
        key: &K,
        direction: Direction,
    ) -> Verdict<Kind> {
        // SAFETY: This is a map of sockets with keys of this type.
        decided(unsafe { Kind::by_key(data, map(self), input(key), direction.flags()) })
    }
}

impl ReusePortSockets {
    /// Choose this socket of the group for the packet. The program still has
    /// to return `ctx.pass()`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example for an empty
    /// place.
    #[inline(always)]
    pub fn select(&'static self, packet: &Context<'_, ReusePort>, index: u32) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and reads an initialized
        // key.
        status(unsafe { raw::sk_select_reuseport(packet.handle(), map(self), input(&index), 0) })
    }
}
