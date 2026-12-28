//! Programs in classic traffic control, which has no kernel links.

use std::io;
use std::num::{NonZeroU16, NonZeroU32};
use std::os::fd::AsFd;

use super::{ProgramError, ProgramFd};
use crate::sys;
use crate::sys::netlink::{Body, Socket, find, unique, word};
use crate::uapi::ProgramType;

/// Size of a `struct tcmsg`.
const MESSAGE: usize = 20;

/// Handle of the only queueing discipline for received packets. Both
/// `clsact` and the older `ingress` have it.
const CLSACT: u32 = 0xffff_0000;

/// Parent of the discipline itself, `TC_H_CLSACT`.
const TC_H_CLSACT: u32 = 0xffff_fff1;

/// Verdict `TC_ACT_UNSPEC`, with which an action adds nothing to that of its
/// program.
const NO_OPINION: i32 = -1;

/// Attributes `TCA_KIND` and `TCA_OPTIONS`. Those of a single action have the
/// same numbers.
const KIND: u16 = 1;
const OPTIONS: u16 = 2;

/// Attribute `TCA_MATCHALL_ACT`, a list of actions with numbers from 1.
const ACTIONS: u16 = 2;

/// Where the name of the program is in a filter and in an action.
const FILTER_NAME: [u16; 2] = [OPTIONS, 7];
const ACTION_NAME: [u16; 5] = [OPTIONS, ACTIONS, 1, OPTIONS, 6];

/// Attribute `TCA_BPF_FLAGS_GEN` with `TCA_CLS_FLAGS_SKIP_SW`: only the network
/// card runs the filter.
const HARDWARE: (u16, u32) = (9, 1 << 1);

/// Every protocol, in network byte order.
#[allow(clippy::cast_possible_truncation, reason = "the number is 3")]
const ANY_PROTOCOL: u16 = (libc::ETH_P_ALL as u16).to_be();

/// A place in classic traffic control, for programs with
/// [`#[tc]`](crate::producer::tc) and
/// [`#[tc_action]`](crate::producer::tc_action).
///
/// On Linux 6.6 or later prefer [`Hook::Tcx`](super::Hook::Tcx), whose link
/// closes together with the process. This way works on older kernels, takes
/// actions and runs beside the filters of other tools.
///
/// ```no_run
/// # use rsl_ebpf::{loader::Object, program::{ProgramError, Traffic}};
/// # use std::num::{NonZeroU16, NonZeroU32};
/// # fn attach(object: &mut Object, eth0: NonZeroU32) -> Result<(), ProgramError> {
/// let count = object.program_mut("count").expect("in this object");
/// count.load()?;
/// let place = Traffic::ingress(eth0).priority(NonZeroU16::MIN);
/// let link = place.attach(count.fd()?)?;
/// // … count for a while …
/// link.detach()?;
/// # Ok(())
/// # }
/// ```
///
/// Some network cards run a classifier themselves. Turn that on with
/// `ethtool -K eth0 hw-tc-offload on`, and load the program for the card:
///
/// ```no_run
/// # use rsl_ebpf::{loader::Object, program::{ProgramError, Traffic, TrafficLink}};
/// # use std::num::NonZeroU32;
/// # fn attach(object: &mut Object, eth0: NonZeroU32) -> Result<TrafficLink, ProgramError> {
/// let count = object.program_mut("count").expect("in this object");
/// count.load_on_hardware(eth0)?;
/// Traffic::ingress(eth0).attach(count.fd()?)
/// # }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Traffic {
    /// Index of the network interface.
    interface: NonZeroU32,

    /// Packets that leave, not those that arrive.
    egress: bool,

    /// Lower runs first. Zero lets Linux choose.
    priority: u16,
}

impl Traffic {
    /// Packets that arrive at an interface.
    #[must_use]
    pub const fn ingress(interface: NonZeroU32) -> Self {
        Self {
            interface,
            egress: false,
            priority: 0,
        }
    }

    /// Packets that leave through an interface.
    #[must_use]
    pub const fn egress(interface: NonZeroU32) -> Self {
        Self {
            interface,
            egress: true,
            priority: 0,
        }
    }

    /// Lower values run first. Without a choice Linux takes one from 32768,
    /// just before the others there. The newest program then runs first, the
    /// opposite of TCX, but after all filters with a lower fixed priority. A
    /// filter that accepts or drops a packet hides it from those after it.
    ///
    /// Several `tc` programs can share a priority, and the newest runs first.
    /// An action needs one of its own.
    #[must_use]
    pub const fn priority(mut self, priority: NonZeroU16) -> Self {
        self.priority = priority.get();
        self
    }

    /// Attach a verified program in the current network namespace.
    ///
    /// The interface gets a `clsact` queueing discipline if it has none. It
    /// stays afterwards, since others may have started to use it.
    ///
    /// An action becomes the only one of a filter that matches all packets.
    /// There `ctx.next()` ends the classification and passes the packet on.
    ///
    /// A program that was [loaded for hardware](super::Program::load_on_hardware)
    /// runs in the network card alone. Attaching it also needs `CAP_BPF`, to
    /// learn that it is one.
    ///
    /// # Errors
    ///
    /// Rejects other kinds of program, and egress on an interface with the
    /// older `ingress` discipline, which would show arriving packets instead.
    /// Returns errors of Linux, such as a missing `CAP_NET_ADMIN`.
    pub fn attach(self, program: &ProgramFd) -> Result<TrafficLink, ProgramError> {
        let kind = match program.kind()? {
            Some(ProgramType::SchedCls) => Kind::Filter,
            Some(ProgramType::SchedAct) => Kind::Action,
            _ => return Err(ProgramError::Mismatch),
        };

        // The interface of a program in hardware. Linux before 4.16 leaves it
        // out, and then it stays zero.
        let (info, _) = sys::info::<84>(program.as_fd(), 8)?;
        let hardware = info.word(80) != 0;

        let mut socket = Socket::open()?;
        self.prepare(&mut socket)?;

        let mut link = TrafficLink {
            socket,
            name: unique()?,
            kind,
            at: Filter {
                interface: self.interface.get(),
                handle: 0,
                parent: CLSACT | if self.egress { 0xfff3 } else { 0xfff2 },
                info: u32::from(self.priority) << 16 | u32::from(ANY_PROTOCOL),
            },
            attached: true,
        };
        let mut body = link.at.body();
        body.text(KIND, kind.name());
        body.nested(OPTIONS, |options| {
            kind.describe(options, program, &link.name);
            if hardware {
                options.number(HARDWARE.0, HARDWARE.1);
            }
        });

        // Linux can fail to answer after it made the filter. From here on
        // every error drops the link, which looks for the filter.
        let flags = libc::NLM_F_CREATE | libc::NLM_F_EXCL;
        link.socket
            .request(libc::RTM_NEWTFILTER, flags, &body, &mut |_, _| ())?;
        link.at = link.find()?.ok_or_else(replaced)?;
        Ok(link)
    }

    /// Make sure that the interface has a place for filters.
    fn prepare(self, socket: &mut Socket) -> Result<(), ProgramError> {
        let mut at = Filter {
            interface: self.interface.get(),
            handle: CLSACT,
            parent: TC_H_CLSACT,
            info: 0,
        };
        let mut body = at.body();
        body.text(KIND, "clsact");
        let flags = libc::NLM_F_CREATE | libc::NLM_F_EXCL;
        match socket.request(libc::RTM_NEWQDISC, flags, &body, &mut |_, _| ()) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            made => return Ok(made?),
        }
        if self.egress {
            // Ask by parent. A handle would have to match as well. Linux
            // sends the answer only to a request with this flag.
            at.handle = 0;
            let mut clsact = false;
            socket.request(
                libc::RTM_GETQDISC,
                libc::NLM_F_ECHO,
                &at.body(),
                &mut |_, body| {
                    let kind = body.get(MESSAGE..).and_then(|rest| find(rest, &[KIND]));
                    clsact |= kind == Some(b"clsact\0");
                },
            )?;
            if !clsact {
                return Err(ProgramError::Choice(
                    "egress, because the interface has an `ingress` discipline and not `clsact`",
                ));
            }
        }
        Ok(())
    }
}

/// How a program takes part in traffic control.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// The program is a filter and decides itself.
    Filter,

    /// The program is the action of a filter that matches everything.
    Action,
}

impl Kind {
    /// Name of the filter.
    const fn name(self) -> &'static str {
        match self {
            Self::Filter => "bpf",
            Self::Action => "matchall",
        }
    }

    /// Fill in the options of a new filter.
    fn describe(self, options: &mut Body, program: &ProgramFd, name: &str) {
        match self {
            Self::Filter => {
                options.descriptor(6, program.as_fd());
                options.text(7, name);

                // The result is a verdict and not the number of a class.
                options.number(8, 1);
            }
            Self::Action => options.nested(ACTIONS, |actions| {
                actions.nested(1, |action| {
                    action.text(KIND, "bpf");
                    action.nested(OPTIONS, |options| {
                        // A new `struct tc_act_bpf` that adds nothing to the
                        // verdict of the program.
                        let mut parameters = [0; 20];
                        parameters[8..12].copy_from_slice(&NO_OPINION.to_ne_bytes());
                        options.bytes(2, &parameters);
                        options.descriptor(5, program.as_fd());
                        options.text(6, name);
                    });
                });
            }),
        }
    }

    /// Whether a filter has a program of this name.
    fn has(self, attributes: &[u8], name: &str) -> bool {
        let path: &[u16] = match self {
            Self::Filter => &FILTER_NAME,
            Self::Action => &ACTION_NAME,
        };
        find(attributes, path).and_then(|found| found.strip_suffix(&[0])) == Some(name.as_bytes())
    }
}

/// Where a filter is, as in a `struct tcmsg`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Filter {
    /// Index of the network interface.
    interface: u32,

    /// Number among the filters with this priority.
    handle: u32,

    /// Direction, as a class of the queueing discipline.
    parent: u32,

    /// Priority and protocol.
    info: u32,
}

impl Filter {
    fn body(self) -> Body {
        let words = [0, self.interface, self.handle, self.parent, self.info];
        Body::new(&words.map(u32::to_ne_bytes).concat())
    }

    /// Split a message into this structure and its attributes.
    fn parse(body: &[u8]) -> Option<(Self, &[u8])> {
        let filter = Self {
            interface: word(body, 4)?,
            handle: word(body, 8)?,
            parent: word(body, 12)?,
            info: word(body, 16)?,
        };
        Some((filter, body.get(MESSAGE..)?))
    }
}

/// A program in classic traffic control. Dropping this removes its filter.
///
/// Linux has no link for such a program. It therefore stays attached if the
/// process ends without dropping this value, for example after a signal, and
/// this value cannot be pinned. Removal needs `CAP_NET_ADMIN` again.
///
/// RSL finds its filter by a unique name and leaves one alone that another
/// tool put in its place. It works in the network namespace of
/// the attachment, whatever the current one is.
#[derive(Debug)]
#[must_use = "dropping this detaches the program"]
pub struct TrafficLink {
    /// Socket in the namespace of the interface.
    socket: Socket,

    /// Name of the program in the filter, which no other filter has.
    name: String,

    /// What kind of filter it is.
    kind: Kind,

    /// Where it is. A new filter has no handle yet and maybe no priority.
    at: Filter,

    /// Not detached yet.
    attached: bool,
}

impl TrafficLink {
    /// The priority, which Linux chose unless [`Traffic::priority`] did.
    #[must_use]
    pub const fn priority(&self) -> u16 {
        (self.at.info >> 16) as u16
    }

    /// Detach and report a failure, which dropping would hide.
    ///
    /// # Errors
    ///
    /// Returns errors of Linux. The kind is [`io::ErrorKind::NotFound`] if
    /// the filter is gone or has another program now.
    pub fn detach(mut self) -> io::Result<()> {
        self.attached = false;
        self.remove()
    }

    /// Look for the filter among those with its priority, or among all.
    fn find(&mut self) -> io::Result<Option<Filter>> {
        let (kind, name, at) = (self.kind, &self.name, self.at);
        let mut found = None;
        let flags = libc::NLM_F_DUMP;
        self.socket
            .request(libc::RTM_GETTFILTER, flags, &at.body(), &mut |_, body| {
                if let Some((filter, attributes)) = Filter::parse(body) {
                    if kind.has(attributes, name) {
                        // Linux may list another parent than the one that
                        // was asked for, which names the same place.
                        found = Some(Filter {
                            parent: at.parent,
                            ..filter
                        });
                    }
                }
            })?;

        // Zero in a request to delete would hit other filters as well.
        Ok(found.filter(|filter| filter.handle != 0 && filter.info >> 16 != 0))
    }

    fn remove(&mut self) -> io::Result<()> {
        let at = self.find()?.ok_or_else(replaced)?;
        let mut body = at.body();
        body.text(KIND, self.kind.name());
        self.socket
            .request(libc::RTM_DELTFILTER, 0, &body, &mut |_, _| ())
    }
}

/// Someone else removed the attachment and possibly made another one.
pub(super) fn replaced() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "the program is no longer attached there",
    )
}

impl Drop for TrafficLink {
    fn drop(&mut self) {
        if self.attached {
            let _ = self.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    #[test]
    fn the_name_is_found_in_both_kinds_of_filter() {
        let mut filter = Body::new(&[]);
        filter.text(KIND, "bpf");
        filter.nested(OPTIONS, |options| options.text(7, "one"));
        assert!(Kind::Filter.has(filter.attributes(0), "one"));
        assert!(!Kind::Filter.has(filter.attributes(0), "on"));
        assert!(!Kind::Action.has(filter.attributes(0), "one"));

        let mut filter = Body::new(&[]);
        filter.nested(OPTIONS, |options| {
            options.nested(ACTIONS, |actions| {
                actions.nested(1, |action| {
                    action.nested(OPTIONS, |options| options.text(6, "two"));
                });
            });
        });
        assert!(Kind::Action.has(filter.attributes(0), "two"));
        assert!(!Kind::Filter.has(filter.attributes(0), "two"));
    }

    #[test]
    fn places_survive_a_message() {
        let at = Filter {
            interface: 1,
            handle: 2,
            parent: 3,
            info: 4,
        };
        let body = at.body();
        let bytes = body.attributes(0);
        assert_eq!(Filter::parse(bytes), Some((at, &[][..])));
        assert_eq!(Filter::parse(&bytes[..MESSAGE - 1]), None);
    }

    #[test]
    fn a_file_that_is_no_program_is_refused() {
        let file = ProgramFd(File::open("/dev/null").unwrap().into());
        assert!(Traffic::ingress(NonZeroU32::MIN).attach(&file).is_err());
    }
}
