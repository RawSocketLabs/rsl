//! Requests to the routing socket of Linux, for the attachments that have no
//! kernel link. Building and reading messages does no I/O.

use std::io;
use std::iter;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// Size of a `struct nlmsghdr`.
const HEADER: usize = 16;

/// Address family of this kind of socket.
#[allow(clippy::cast_possible_truncation, reason = "the number is 16")]
const FAMILY: u16 = libc::AF_NETLINK as u16;

/// Room for one datagram. Linux sends at most 32 KiB at once.
const DATAGRAM: usize = 1 << 16;

/// The dump changed while Linux wrote it.
const INTERRUPTED: u16 = 0x10;

/// The refused request is not repeated in the answer.
const CAPPED: u16 = 0x100;

/// Linux explains the refusal in attributes.
const EXPLAINED: u16 = 0x200;

/// `NETLINK_GET_STRICT_CHK`: the header of a request for a list is a filter.
const STRICT: i32 = 12;

/// Marks an attribute that holds others.
const NESTED: u16 = 1 << 15;

/// Bits of an attribute's type that are not flags.
const TYPE: u16 = 0x3fff;

/// A refusal with the explanation of Linux.
#[derive(Debug, thiserror::Error)]
#[error("{error}: {reason}")]
struct Refusal {
    /// Why, in the words of Linux.
    reason: String,

    /// The error behind the number.
    error: io::Error,
}

/// The body of a message: a fixed structure and attributes.
#[derive(Clone, Debug)]
pub(crate) struct Body(Vec<u8>);

impl Body {
    /// Start with the structure that this kind of request has.
    pub(crate) fn new(structure: &[u8]) -> Self {
        Self(structure.to_vec())
    }

    pub(crate) fn bytes(&mut self, id: u16, value: &[u8]) {
        let len = u16::try_from(value.len() + 4).expect("invariant: attributes are short");
        self.0.extend(len.to_ne_bytes());
        self.0.extend(id.to_ne_bytes());
        self.0.extend(value);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
    }

    pub(crate) fn number(&mut self, id: u16, value: u32) {
        self.bytes(id, &value.to_ne_bytes());
    }

    /// The number of a descriptor, which has to stay open until Linux read it.
    pub(crate) fn descriptor(&mut self, id: u16, value: BorrowedFd<'_>) {
        self.bytes(id, &value.as_raw_fd().to_ne_bytes());
    }

    pub(crate) fn text(&mut self, id: u16, value: &str) {
        self.bytes(id, &[value.as_bytes(), &[0]].concat());
    }

    pub(crate) fn nested(&mut self, id: u16, fill: impl FnOnce(&mut Self)) {
        let mut inner = Self(Vec::new());
        fill(&mut inner);
        self.bytes(id | NESTED, &inner.0);
    }

    /// Everything after the fixed structure.
    pub(crate) fn attributes(&self, structure: usize) -> &[u8] {
        &self.0[structure..]
    }

    /// The whole message.
    fn message(&self, kind: u16, flags: i32, sequence: u32) -> Vec<u8> {
        let len = u32::try_from(HEADER + self.0.len()).expect("invariant: requests are short");
        let flags = u16::try_from(flags).expect("invariant: flags have 16 bits");
        let mut message = Vec::with_capacity(HEADER + self.0.len());
        message.extend(len.to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend(flags.to_ne_bytes());
        message.extend(sequence.to_ne_bytes());
        message.extend([0; 4]);
        message.extend(&self.0);
        message
    }
}

fn half(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// The number at a place of a structure or attribute, if it is that long.
pub(crate) fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// The attributes in these bytes, up to the first malformed one.
fn attributes(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    iter::from_fn(move || {
        let len = usize::from(half(bytes, 0)?);
        let id = half(bytes, 2)? & TYPE;
        let value = bytes.get(4..len)?;
        bytes = bytes.get(len.next_multiple_of(4)..).unwrap_or_default();
        Some((id, value))
    })
}

/// Follow a path through nested attributes.
pub(crate) fn find<'a>(bytes: &'a [u8], path: &[u16]) -> Option<&'a [u8]> {
    path.iter().try_fold(bytes, |bytes, id| {
        attributes(bytes)
            .find(|(found, _)| found == id)
            .map(|(_, value)| value)
    })
}

/// A name that only one attachment has. Linux keeps it, which tells our own
/// attachment from any other in its place.
///
/// The hash keys of the standard library would not do. A forked process
/// repeats those of its parent.
pub(crate) fn unique() -> io::Result<String> {
    let mut bytes = [0; 8];

    // SAFETY: The buffer is writable and has the passed size.
    let len = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    match usize::try_from(len) {
        Ok(8) => Ok(format!("rsl:{:016x}", u64::from_ne_bytes(bytes))),
        Ok(_) => Err(super::invalid("too few random bytes")),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

/// The answers to one request.
struct Answers {
    /// Number of the request.
    sequence: u32,

    /// Linux saw a change while it wrote the list.
    interrupted: bool,

    /// The last answer has come, good or bad.
    ended: bool,
}

impl Answers {
    /// Pass each message to the caller. Returns true after the last one.
    fn read(&mut self, mut bytes: &[u8], each: &mut dyn FnMut(u16, &[u8])) -> io::Result<bool> {
        while !bytes.is_empty() {
            let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed answer");
            let len = word(bytes, 0).ok_or_else(malformed)? as usize;
            let kind = half(bytes, 4).ok_or_else(malformed)?;
            let flags = half(bytes, 6).ok_or_else(malformed)?;
            let sequence = word(bytes, 8).ok_or_else(malformed)?;
            let body = bytes.get(HEADER..len).ok_or_else(malformed)?;
            bytes = bytes.get(len.next_multiple_of(4)..).unwrap_or_default();

            // An earlier request can have ended before its last answer.
            if sequence != self.sequence {
                continue;
            }
            self.interrupted |= flags & INTERRUPTED != 0;
            match i32::from(kind) {
                libc::NLMSG_NOOP => {}
                libc::NLMSG_ERROR | libc::NLMSG_DONE => {
                    self.ended = true;

                    // The last message of a list has no number on some
                    // versions of Linux.
                    let code = body
                        .first_chunk()
                        .map_or(0, |code| i32::from_ne_bytes(*code));
                    if code < 0 {
                        let list = i32::from(kind) == libc::NLMSG_DONE;
                        return Err(refusal(code.wrapping_neg(), flags, list, body));
                    }
                    if self.interrupted {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    return Ok(true);
                }
                _ => each(kind, body),
            }
        }
        Ok(false)
    }
}

/// Read the end of a list or a `struct nlmsgerr`, and what follows it.
fn refusal(code: i32, flags: u16, list: bool, body: &[u8]) -> io::Error {
    let source = io::Error::from_raw_os_error(code);
    let reason = || {
        let repeated = if list {
            0
        } else if flags & CAPPED == 0 {
            word(body, 4)? as usize
        } else {
            HEADER
        };
        let explained = body.get(4 + repeated.next_multiple_of(4)..)?;
        let reason = find(explained, &[1])?;
        let reason = String::from_utf8_lossy(reason);
        Some(reason.trim_end_matches('\0').to_owned())
    };

    // Rust has no kind for this number, with which Linux reports a missing
    // route.
    let kind = match code {
        libc::ESRCH => io::ErrorKind::NotFound,
        _ => source.kind(),
    };
    match (flags & EXPLAINED != 0).then(reason).flatten() {
        Some(reason) => io::Error::new(
            kind,
            Refusal {
                reason,
                error: source,
            },
        ),
        None if kind != source.kind() => io::Error::new(kind, source),
        None => source,
    }
}

/// A socket for requests. It stays in the network namespace in which it was
/// opened, wherever it is used later.
#[derive(Debug)]
pub(crate) struct Socket {
    /// Connected to the kernel, so that nobody else can answer.
    fd: OwnedFd,

    /// Number of the last request.
    sequence: u32,

    /// Linux took the last request, and its answer is missing.
    unanswered: bool,
}

impl Socket {
    pub(crate) fn open() -> io::Result<Self> {
        let kind = libc::SOCK_RAW | libc::SOCK_CLOEXEC;

        // SAFETY: This call takes only numbers.
        let socket = unsafe { libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_ROUTE) };
        if socket < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: Linux just made this descriptor for us.
        let socket = unsafe { OwnedFd::from_raw_fd(socket) };

        // Linux explains refusals since version 4.12.
        let on = 1i32.to_ne_bytes();
        let _ = option(&socket, libc::SOL_NETLINK, libc::NETLINK_EXT_ACK, &on);
        let _ = option(&socket, libc::SOL_NETLINK, libc::NETLINK_CAP_ACK, &on);

        // Since version 4.20 it can leave routes out of a list.
        let _ = option(&socket, libc::SOL_NETLINK, STRICT, &on);

        // A struct sockaddr_nl. All but the family is zero for the kernel.
        let mut kernel = [0u16; 6];
        kernel[0] = FAMILY;

        // SAFETY: The address is live and has the passed size.
        if unsafe { libc::connect(socket.as_raw_fd(), kernel.as_ptr().cast(), 12) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd: socket,
            sequence: 0,
            unanswered: false,
        })
    }

    /// Whether a request that failed can have had an effect. After a refusal
    /// it had none.
    pub(crate) const fn unanswered(&self) -> bool {
        self.unanswered
    }

    /// Send one request and pass each answer to the caller, with its type
    /// and body. Linux works on a request while it is sent.
    pub(crate) fn request(
        &mut self,
        kind: u16,
        flags: i32,
        body: &Body,
        each: &mut dyn FnMut(u16, &[u8]),
    ) -> io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        let flags = libc::NLM_F_REQUEST | libc::NLM_F_ACK | flags;
        let message = body.message(kind, flags, self.sequence);
        let fd = self.fd.as_raw_fd();
        self.unanswered = false;

        // SAFETY: The message is live and has the passed size.
        if unsafe { libc::send(fd, message.as_ptr().cast(), message.len(), 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        self.unanswered = true;
        let mut answers = Answers {
            sequence: self.sequence,
            interrupted: false,
            ended: false,
        };
        let mut buffer = vec![0; DATAGRAM];
        loop {
            // Every answer is there already, so none is worth waiting for.
            // With MSG_TRUNC Linux returns the full size of a longer one.
            let options = libc::MSG_DONTWAIT | libc::MSG_TRUNC;

            // SAFETY: The buffer is writable and has the passed size.
            let len = unsafe { libc::recv(fd, buffer.as_mut_ptr().cast(), DATAGRAM, options) };
            let len = usize::try_from(len).map_err(|_| io::Error::last_os_error())?;
            let answer = buffer
                .get(..len)
                .ok_or_else(|| super::invalid("the answer of Linux is too long"))?;
            let result = answers.read(answer, each);
            self.unanswered = !answers.ended;
            if result? {
                return Ok(());
            }
        }
    }
}

fn option(socket: &OwnedFd, level: i32, name: i32, value: &[u8; 4]) -> io::Result<()> {
    // SAFETY: The value is live and has the passed size.
    let status =
        unsafe { libc::setsockopt(socket.as_raw_fd(), level, name, value.as_ptr().cast(), 4) };
    if status < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    #[test]
    fn a_refusal_is_an_answer() {
        let mut socket = Socket::open().unwrap();
        let mut ask = || socket.request(0x3ff, 0, &Body::new(&[0; 16]), &mut |_, _| ());
        assert!(ask().is_err(), "Linux has no such request");
        assert!(!socket.unanswered());
    }

    fn error(code: i32, flags: u16, rest: &[u8]) -> Vec<u8> {
        let mut body = Body::new(&(-code).to_ne_bytes());
        body.0.extend(rest);
        let kind = u16::try_from(libc::NLMSG_ERROR).unwrap();
        body.message(kind, i32::from(flags), 7)
    }

    fn answers() -> Answers {
        Answers {
            sequence: 7,
            interrupted: false,
            ended: false,
        }
    }

    #[test]
    fn attributes_nest_and_end_at_the_first_malformed_one() {
        let mut body = Body::new(&[9; 4]);
        body.text(1, "bpf");
        body.nested(2, |options| {
            options.bytes(3, &[1, 2, 3, 4, 5]);
            options.number(4, 77);
        });
        let bytes = body.attributes(4);
        assert_eq!(find(bytes, &[1]), Some(&b"bpf\0"[..]));
        assert_eq!(find(bytes, &[2, 3]), Some(&[1, 2, 3, 4, 5][..]));
        assert_eq!(word(find(bytes, &[2, 4]).unwrap(), 0), Some(77));
        assert_eq!(find(bytes, &[4]), None);
        for end in 0..bytes.len() {
            assert_eq!(find(&bytes[..end], &[2, 4]), None);
        }

        // An attribute without room for its own header must not loop.
        assert_eq!(find(&[0; 8], &[1]), None);
        assert_eq!(find(&[3, 0, 1, 0, 0, 0, 0, 0], &[1]), None);
    }

    #[test]
    fn answers_end_with_an_acknowledgement() {
        let mut seen = Vec::new();
        let mut each = |kind, body: &[u8]| seen.push((kind, body.to_vec()));
        let body = Body::new(&[5; 8]);
        let stale = body.message(44, 0, 6);
        let first = [stale, body.message(44, 0, 7)].concat();
        let mut answers = answers();
        assert!(!answers.read(&first, &mut each).unwrap());
        assert!(answers.read(&error(0, 0, &[0; 16]), &mut each).unwrap());
        assert_eq!(seen, [(44, vec![5; 8])]);
    }

    #[test]
    fn a_list_that_changed_is_incomplete() {
        let done = u16::try_from(libc::NLMSG_DONE).unwrap();
        let part = Body::new(&[]).message(24, i32::from(INTERRUPTED), 7);
        let end = Body::new(&[0; 4]).message(done, 0, 7);
        let mut answers = answers();
        assert!(!answers.read(&part, &mut |_, _| ()).unwrap());
        let error = answers.read(&end, &mut |_, _| ()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn refusals_carry_the_reason() {
        let mut reason = Body::new(&[]);
        reason.text(1, "no such filter");

        // With and without the refused request of 20 bytes.
        let mut whole = 20u32.to_ne_bytes().to_vec();
        whole.extend([0; 16]);
        let short = [&whole[..16], &reason.0].concat();
        let whole = [&whole[..], &reason.0].concat();
        for (flags, rest) in [(EXPLAINED | CAPPED, short), (EXPLAINED, whole)] {
            let bytes = error(libc::ENOENT, flags, &rest);
            let error = answers().read(&bytes, &mut |_, _| ()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert!(error.to_string().ends_with(": no such filter"), "{error}");
        }
        let bytes = error(libc::EPERM, 0, &[0; 16]);
        let error = answers().read(&bytes, &mut |_, _| ()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EPERM));
    }

    #[test]
    fn malformed_answers_are_errors() {
        let whole = Body::new(&[5; 8]).message(44, 0, 7);
        for end in 1..whole.len() {
            assert!(answers().read(&whole[..end], &mut |_, _| ()).is_err());
        }
        let mut short = whole;
        short[0] = 15;
        assert!(answers().read(&short, &mut |_, _| ()).is_err());
    }
}
