//! Position of a program among the packet filters of the kernel.

use crate::sys::link::Details;

/// Network protocol of a [`Netfilter`] hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Protocol {
    /// IPv4.
    Ipv4 = 2,

    /// IPv6.
    Ipv6 = 10,
}

/// Point on the way of a packet through the IP stack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Stage {
    /// Received, before the routing decision.
    PreRouting = 0,

    /// Routed to a local socket.
    LocalIn = 1,

    /// Routed to another interface.
    Forward = 2,

    /// Sent by a local socket.
    LocalOut = 3,

    /// About to leave.
    PostRouting = 4,
}

/// A netfilter hook for [`super::Hook::Netfilter`]. The kernel refuses a
/// second program with the same stage and priority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Netfilter {
    /// Protocol of the packets.
    protocol: Protocol,

    /// Point in the stack.
    stage: Stage,

    /// Lower runs first.
    priority: i32,

    /// Join IP fragments before the program sees them.
    defragment: bool,
}

impl Netfilter {
    /// A hook with priority 0, the one of an ordinary filter table.
    #[must_use]
    pub const fn new(protocol: Protocol, stage: Stage) -> Self {
        Self {
            protocol,
            stage,
            priority: 0,
            defragment: false,
        }
    }

    /// Lower values run first. The kernel reserves both extremes.
    #[must_use]
    pub const fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Join IP fragments first. This needs a priority above -400.
    #[must_use]
    pub const fn defragment(mut self) -> Self {
        self.defragment = true;
        self
    }

    pub(super) fn details(self) -> Details<'static> {
        Details::Netfilter {
            family: self.protocol as u32,
            hook: self.stage as u32,
            priority: self.priority,
            flags: u32::from(self.defragment),
        }
    }
}
