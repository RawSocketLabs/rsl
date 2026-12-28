//! Send packets to interfaces, CPUs and `AF_XDP` sockets.

use super::access::{input, map};
use super::{CpuMap, DeviceHash, DeviceMap, Otherwise, XdpSockets};
use crate::producer::context::{Context, Verdict, Xdp, decided};
use crate::producer::raw;

/// Send the packet to every entry (`BPF_F_BROADCAST`).
const BROADCAST: u64 = 8;

/// Leave out the interface that received it (`BPF_F_EXCLUDE_INGRESS`).
const EXCEPT_INGRESS: u64 = 16;

macro_rules! targets {
    ($($name:ident, $key:ident, $target:literal;)*) => {$(
        impl $name {
            #[doc = concat!("Hand the packet to ", $target, ", or do what `missing` says if")]
            /// there is none.
            ///
            /// ```ignore
            /// OTHERS.redirect(&ctx, 0, Otherwise::Pass)
            /// ```
            #[inline(always)]
            pub fn redirect(
                &'static self,
                _: &Context<'_, Xdp>,
                $key: u32,
                missing: Otherwise,
            ) -> Verdict<Xdp> {
                // SAFETY: The helper takes numbers and checks them. It
                // returns the lowest two bits of the flags for an empty place.
                decided(unsafe {
                    raw::redirect_map(map(self), u64::from($key), missing as u64)
                })
            }
        }
    )*};
}

targets! {
    DeviceMap, index, "the interface at this index";
    DeviceHash, key, "the interface with this key";
    CpuMap, cpu, "this CPU";
    XdpSockets, index, "the socket at this index";
}

macro_rules! present {
    ($($name:ident, $key:ident;)*) => {$(
        impl $name {
            /// Is there a target?
            #[inline(always)]
            #[must_use]
            pub fn contains(&'static self, $key: u32) -> bool {
                // SAFETY: The helper reads a key of four bytes.
                unsafe { !raw::map_lookup_elem(map(self), input(&$key)).is_null() }
            }
        }
    )*};
}

present! {
    DeviceMap, index;
    DeviceHash, key;
    XdpSockets, index;
}

macro_rules! broadcasts {
    ($($name:ident)*) => {$(
        impl $name {
            /// Send a copy of the packet out of every interface in the map
            /// except the one that received it.
            #[inline(always)]
            pub fn broadcast(&'static self, _: &Context<'_, Xdp>) -> Verdict<Xdp> {
                // SAFETY: The helper ignores the key for a broadcast.
                decided(unsafe {
                    raw::redirect_map(map(self), 0, BROADCAST | EXCEPT_INGRESS)
                })
            }
        }
    )*};
}

broadcasts!(DeviceMap DeviceHash);
