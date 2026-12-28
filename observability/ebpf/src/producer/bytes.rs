//! Bytes whose number is known only when the program runs.
//!
//! [`Bytes`] is a view of a packet, of an event in a [`Ring`], of a value in a
//! map or of a file. Linux checks each access when it happens, so an offset or
//! a length can be any number, and a wrong one is an error instead of a
//! program that Linux refuses. Linux calls such a view a dynptr.
//!
//! A view exists only during a closure, because Linux knows it by its place on
//! the stack and has to get some of them back:
//!
//! ```ignore
//! let sent = EVENTS.send_with(8 + len, |event| {
//!     event.write(0, &len)?;
//!     path.read_into(event, 8..8 + u64::from(len))
//! });
//!
//! let port = ctx.bytes(|packet| packet.read::<[u8; 2]>(36));
//! ```
//!
//! | View of | From | Linux |
//! |---|---|---|
//! | A [`Packet`] | [`SkBuff::bytes`], [`XdpFrame::bytes`], [`Bytes::of_packet`] | 6.4 |
//! | The data that XDP left for a packet | [`SkBuff::metadata`] | 6.18 |
//! | A [`Record`] in a ring | [`Ring::send_with`] | 5.19 |
//! | [`Memory`] | [`Slot::bytes`] | 5.19 |
//! | What the host sent, as [`Memory`] | [`UserRing::receive`] | 6.1 |
//! | A [`File`] | [`Bytes::of_file`] | 6.19 |
//!
//! [`UserPtr::read_into`] and its neighbors copy from an address into a view.
//! Another kernel function that takes a `struct bpf_dynptr` can be declared in
//! an `extern "C"` block and called with [`Bytes::as_ptr`].
//!
//! [`SkBuff::bytes`]: super::context::SkBuff::bytes
//! [`SkBuff::metadata`]: super::context::SkBuff::metadata
//! [`XdpFrame::bytes`]: super::context::XdpFrame::bytes
//! [`Ring`]: super::Ring
//! [`Ring::send_with`]: super::Ring::send_with
//! [`UserRing::receive`]: super::UserRing::receive

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::{PhantomData, PhantomPinned};
use core::mem::MaybeUninit;
use core::ops::Range;

use super::helpers::{fill, size, status};
use super::maps::Slot;
use super::{KernelPtr, UserPtr, raw};
use crate::Plain;

/// What the kernel returns for an offset or a length outside of a view
/// (`-E2BIG`).
const OUTSIDE: i64 = -7;

unsafe extern "C" {
    fn bpf_dynptr_from_skb(packet: *mut c_void, flags: u64, view: *mut c_void) -> i32;
    fn bpf_dynptr_from_skb_meta(packet: *mut c_void, flags: u64, view: *mut c_void) -> i32;
    fn bpf_dynptr_from_xdp(packet: *mut c_void, flags: u64, view: *mut c_void) -> i32;
    fn bpf_dynptr_from_file(file: *mut c_void, flags: u32, view: *mut c_void) -> i32;
    fn bpf_dynptr_file_discard(view: *mut c_void) -> i32;

    fn bpf_dynptr_slice(
        view: *const c_void,
        offset: u64,
        buffer: *mut c_void,
        size: u64,
    ) -> *const c_void;
    fn bpf_dynptr_size(view: *const c_void) -> u64;
    fn bpf_dynptr_is_rdonly(view: *const c_void) -> bool;
    fn bpf_dynptr_clone(view: *const c_void, copy: *mut c_void) -> i32;
    fn bpf_dynptr_adjust(view: *const c_void, start: u64, end: u64) -> i32;
    fn bpf_dynptr_memset(view: *const c_void, offset: u64, size: u64, value: u8) -> i32;
    fn bpf_dynptr_copy(
        to: *const c_void,
        to_offset: u64,
        from: *const c_void,
        from_offset: u64,
        size: u64,
    ) -> i32;
}

mod sealed {
    use super::{Bytes, Plain};

    pub trait Sealed: Sized {
        /// The highest offset or length for the kernel. Before Linux 6.19 it
        /// took only the lower 32 bits of one. No view but that of a file can
        /// be that large, so the kernel refuses this one, as it should.
        const LIMIT: u64;

        /// Whether a change can move the bytes, as for a `struct sk_buff`.
        const MOVES: bool = false;

        /// Copy a value out of the view.
        fn read<T: Plain>(bytes: &Bytes<Self>, offset: u64) -> Result<T, i64>;
    }
}

/// What a view shows: a [`Packet`], a [`Frame`], a [`Record`], [`Memory`] or a
/// [`File`].
pub trait Source: sealed::Sealed {}

/// A [`Source`] with a size, of which a program can view a part and which it
/// can change, unless [`Bytes::is_read_only`].
pub trait Bounded: Source {}

/// The bytes of a packet, also in parts that a program cannot reach directly.
pub enum Packet {}

/// The bytes of a packet in an XDP program.
pub enum Frame {}

/// An event in a [`Ring`](super::Ring) that the host cannot see yet.
pub enum Record {}

/// The value of a map, or a record in a [`UserRing`](super::UserRing).
pub enum Memory {}

/// The contents of a file, which can change at any time.
pub enum File {}

/// Copy a value with a helper, which works for every view.
#[inline(always)]
fn copy<S: sealed::Sealed, T: Plain>(bytes: &Bytes<S>, offset: u64) -> Result<T, i64> {
    let offset = offset.min(S::LIMIT);

    // SAFETY: The view is live. The helper writes all of the value or fails.
    unsafe { fill(|to, size| raw::dynptr_read(to, size.into(), bytes.as_ptr(), offset, 0)) }
}

impl sealed::Sealed for Packet {
    const LIMIT: u64 = u32::MAX as u64;
    const MOVES: bool = true;

    // Usually this finds the bytes in place, and then the program loads only
    // the members that it uses.
    #[inline(always)]
    fn read<T: Plain>(bytes: &Bytes<Self>, offset: u64) -> Result<T, i64> {
        let mut buffer = MaybeUninit::<T>::uninit();
        let offset = offset.min(Self::LIMIT);

        // SAFETY: The view is live, and the buffer has the given size.
        let place = unsafe {
            bpf_dynptr_slice(
                bytes.as_ptr(),
                offset,
                buffer.as_mut_ptr().cast(),
                size::<T>().into(),
            )
        };
        if place.is_null() {
            Err(OUTSIDE)
        } else {
            // SAFETY: The kernel returned the address of that many bytes, in
            // the packet or in the buffer. Any bytes are a T. The packet
            // cannot change before this copy.
            Ok(unsafe { place.cast::<T>().read_unaligned() })
        }
    }
}

macro_rules! sources {
    ($($name:ident: $limit:expr,)*) => {$(
        impl sealed::Sealed for $name {
            const LIMIT: u64 = $limit;

            #[inline(always)]
            fn read<T: Plain>(bytes: &Bytes<Self>, offset: u64) -> Result<T, i64> {
                copy(bytes, offset)
            }
        }
    )*};
}

sources! {
    // `bpf_dynptr_slice` does not report bytes that are gone since the program
    // made the frame shorter. The helper does.
    Frame: u32::MAX as u64,
    Record: u32::MAX as u64,
    Memory: u32::MAX as u64,
    File: u64::MAX,
}

impl Source for Packet {}
impl Source for Frame {}
impl Source for Record {}
impl Source for Memory {}
impl Source for File {}

impl Bounded for Packet {}
impl Bounded for Frame {}
impl Bounded for Record {}
impl Bounded for Memory {}

/// A view of bytes whose number is known only when the program runs. See the
/// [module](self) for how to get one.
///
/// An offset counts from the start of the view.
#[repr(C)]
pub struct Bytes<S> {
    /// The `struct bpf_dynptr`, which only the kernel reads and writes.
    state: UnsafeCell<[u64; 2]>,

    source: PhantomData<*const S>,

    /// Linux forgets a view that moves.
    place: PhantomPinned,
}

/// Let the kernel make a view, and show it to a closure if that worked.
#[inline(always)]
fn show<S, R>(
    make: impl FnOnce(*mut c_void) -> i64,
    body: impl FnOnce(&Bytes<S>) -> Result<R, i64>,
) -> Result<R, i64> {
    let mut view = MaybeUninit::<Bytes<S>>::uninit();
    let view = view.as_mut_ptr();
    let result = status(make(view.cast())).and_then(|()| {
        // SAFETY: The kernel wrote the two words. The view stays in this place
        // until the closure has ended, and only shared references to it exist.
        body(unsafe { &*view })
    });

    // The compiler uses this place again for other values. The verifier does
    // not let a helper write there while it still takes it for a view, even
    // for one that the kernel could not make. A store ends that.
    //
    // SAFETY: The place is still this function's own, and nothing uses the
    // view any more.
    unsafe { view.cast::<u64>().write_volatile(0) };
    result
}

/// As [`show`], for a view that the kernel must get back, even after it
/// failed to make one.
#[inline(always)]
pub(super) fn lend<S>(
    make: impl FnOnce(*mut c_void) -> i64,
    body: impl FnOnce(&Bytes<S>) -> Result<(), i64>,
    finish: impl FnOnce(*mut c_void, bool),
) -> Result<(), i64> {
    let mut view = MaybeUninit::<Bytes<S>>::uninit();
    let view = view.as_mut_ptr();
    let result = status(make(view.cast())).and_then(|()| {
        // SAFETY: As for `show`.
        body(unsafe { &*view })
    });
    finish(view.cast(), result.is_ok());
    result
}

impl<S> Bytes<S> {
    /// The `struct bpf_dynptr`, for a function of the kernel that takes one.
    /// Such a function must not release it.
    #[inline(always)]
    #[must_use]
    pub const fn as_ptr(&self) -> *const c_void {
        self.state.get().cast_const().cast()
    }
}

impl<S: Source> Bytes<S> {
    /// Copy a value out of the view. It can be at any offset, aligned or not.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if the value is not completely inside of
    /// the view. For a file this also happens for a part that is not in
    /// memory, unless the program is `sleepable`.
    #[inline(always)]
    pub fn read<T: Plain>(&self, offset: u64) -> Result<T, i64> {
        S::read(self, offset)
    }
}

impl<S: Bounded> Bytes<S> {
    /// Number of bytes in the view. Needs Linux 6.5.
    #[inline(always)]
    #[must_use]
    pub fn len(&self) -> u64 {
        // SAFETY: The view is live.
        unsafe { bpf_dynptr_size(self.as_ptr()) }
    }

    /// Whether there are no bytes. Needs Linux 6.5.
    #[inline(always)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether every change fails, as for the packet of a program that may
    /// only look at it. Needs Linux 6.5.
    #[inline(always)]
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        // SAFETY: The view is live.
        unsafe { bpf_dynptr_is_rdonly(self.as_ptr()) }
    }

    /// Replace a value, at any offset. This does not correct the checksums of
    /// a packet. [`SkBuff::store`](super::context::SkBuff::store) can do that.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if the value does not fit or the view is
    /// read-only.
    #[inline(always)]
    pub fn write<T: Plain>(&self, offset: u64, value: &T) -> Result<(), i64> {
        let from = (&raw const *value).cast_mut().cast();
        let offset = offset.min(S::LIMIT);

        // SAFETY: The view is live, and the helper only reads the value, whose
        // bytes are all initialized.
        status(unsafe { raw::dynptr_write(self.as_ptr(), offset, from, size::<T>().into(), 0) })
    }

    /// Set all bytes of a range to one value. Needs Linux 6.17.
    ///
    /// # Errors
    ///
    /// As for [`Self::write`].
    #[inline(always)]
    pub fn set_all(&self, range: Range<u64>, value: u8) -> Result<(), i64> {
        let (start, len) = split::<S>(&range);

        // SAFETY: The view is live, and the kernel checks the range.
        status(unsafe { bpf_dynptr_memset(self.as_ptr(), start, len, value) }.into())
    }

    /// Copy a range of another view to `offset` of this one. Needs Linux 6.15.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if either range is not completely inside
    /// of its view, or if this one is read-only. Some of the bytes can have
    /// changed even so.
    ///
    /// Copying a [`Packet`] to itself does not compile, because the change can
    /// move the bytes that are still to be read. Ranges of one [`Frame`] must
    /// not overlap if it has more than one buffer.
    #[inline(always)]
    pub fn copy_from<O: Source>(
        &self,
        offset: u64,
        other: &Bytes<O>,
        range: Range<u64>,
    ) -> Result<(), i64> {
        const {
            assert!(
                !(S::MOVES && O::MOVES),
                "a packet cannot be copied to itself, so read a value and write it"
            );
        }
        let offset = offset.min(S::LIMIT);
        let (start, len) = split::<O>(&range);

        // SAFETY: Both views are live, and the kernel checks the ranges.
        status(unsafe { bpf_dynptr_copy(self.as_ptr(), offset, other.as_ptr(), start, len) }.into())
    }

    /// View only a range of these bytes. Needs Linux 6.5, and 7.1 for a part
    /// of a ring event.
    ///
    /// ```ignore
    /// packet.part(34..packet.len(), |udp| udp.read::<[u8; 2]>(2))
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if the range is not completely inside of
    /// the view, and otherwise what the closure returns.
    #[inline(always)]
    pub fn part<R>(
        &self,
        range: Range<u64>,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        let (start, end) = (range.start.min(S::LIMIT), range.end.min(S::LIMIT));

        // SAFETY: This view is live, and the kernel fills the place of the
        // new one.
        show(
            |to| unsafe { bpf_dynptr_clone(self.as_ptr(), to) }.into(),
            |part: &Self| {
                // SAFETY: The new view is live. No other one changes with it.
                status(unsafe { bpf_dynptr_adjust(part.as_ptr(), start, end) }.into())?;
                body(part)
            },
        )
    }
}

/// Start and length of a range. One that ends before it starts gets a length
/// that no view has, so the kernel refuses it.
#[inline(always)]
fn split<S: Source>(range: &Range<u64>) -> (u64, u64) {
    let len = range.end.wrapping_sub(range.start);
    (range.start.min(S::LIMIT), len.min(S::LIMIT))
}

impl Bytes<Packet> {
    /// View a packet that a program has as a `struct sk_buff` of the kernel,
    /// as a parameter of `tp_btf` or `fentry` or as a member of a `netfilter`
    /// context. Needs Linux 6.4, and 6.12 for `tp_btf` and `fentry`.
    ///
    /// # Errors
    ///
    /// Returns what the closure returns.
    #[inline(always)]
    pub fn of_packet<T, R>(
        packet: KernelPtr<T>,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        // SAFETY: The verifier refuses anything but a packet that is alive.
        unsafe { Self::of_context(packet.address() as *mut c_void, body) }
    }

    /// View the packet behind the context of a program.
    ///
    /// # Safety
    ///
    /// The pointer has to be the live context, or a pointer that the verifier
    /// checks.
    #[inline(always)]
    pub(super) unsafe fn of_context<R>(
        context: *mut c_void,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        // SAFETY: The caller passes the packet, and the view is a free place.
        show(
            |to| unsafe { bpf_dynptr_from_skb(context, 0, to) }.into(),
            body,
        )
    }

    /// View the data in front of a packet.
    ///
    /// # Safety
    ///
    /// The pointer has to be the live context.
    #[inline(always)]
    pub(super) unsafe fn of_metadata<R>(
        context: *mut c_void,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        // SAFETY: As above.
        show(
            |to| unsafe { bpf_dynptr_from_skb_meta(context, 0, to) }.into(),
            body,
        )
    }
}

impl Bytes<Frame> {
    /// View the frame of an XDP program.
    ///
    /// # Safety
    ///
    /// The pointer has to be the live context.
    #[inline(always)]
    pub(super) unsafe fn of_frame<R>(
        context: *mut c_void,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        // SAFETY: As above.
        show(
            |to| unsafe { bpf_dynptr_from_xdp(context, 0, to) }.into(),
            body,
        )
    }
}

impl Bytes<File> {
    /// View the contents of a file, as an `lsm` or `fentry` program gets one.
    /// Needs Linux 6.19.
    ///
    /// ```ignore
    /// #[lsm(file_post_open, sleepable)]
    /// fn opened(file: KernelPtr<u8>) -> i32 {
    ///     let mode = file.get(field!(file.f_mode: u32));
    ///     if !mode.is_ok_and(|mode| mode & FMODE_READ != 0) {
    ///         return 0;
    ///     }
    ///     let start = Bytes::of_file(file, |bytes| bytes.read::<[u8; 2]>(0));
    ///     if start == Ok(*b"#!") { -EACCES } else { 0 }
    /// }
    /// ```
    ///
    /// A `sleepable` program waits for contents that are not in memory yet. For
    /// that the file must be open, so such a program cannot read in the hook
    /// `file_open`, which decides whether to open it. The file must also be
    /// open for reading, as the example checks. Otherwise reads fail and Linux
    /// logs a warning, which stops a machine that has `panic_on_warn`. In
    /// [`rcu`](super::rcu) or another section that cannot sleep, make the view
    /// inside of the section.
    ///
    /// Any other program finds only what is in memory, and reads zeros between
    /// the end of the file and the end of its last piece in memory.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if there is no memory for the view, and
    /// otherwise what the closure returns.
    #[inline(always)]
    pub fn of_file<T, R>(
        file: KernelPtr<T>,
        body: impl FnOnce(&Self) -> Result<R, i64>,
    ) -> Result<R, i64> {
        let mut answer = None;
        lend(
            // SAFETY: The verifier refuses anything but a file that is held.
            |to| unsafe { bpf_dynptr_from_file(file.address() as *mut c_void, 0, to) }.into(),
            |bytes| {
                answer = Some(body(bytes));
                Ok(())
            },
            // SAFETY: This gives the view back once, whether or not it shows
            // something. No reference to it is left.
            |view, _| {
                unsafe { bpf_dynptr_file_discard(view) };
            },
        )?;
        answer.unwrap_or(Err(OUTSIDE))
    }
}

impl<V: Plain> Slot<V> {
    /// View the bytes of a value in a map, to use offsets and lengths that are
    /// known only when the program runs. Needs Linux 5.19. Linux refuses a value
    /// of 16 MiB or more with `-E2BIG`.
    ///
    /// Others can use the value at the same time, so a copy can have old and
    /// new bytes.
    ///
    /// # Errors
    ///
    /// Returns what the closure returns.
    #[inline(always)]
    pub fn bytes<R>(self, body: impl FnOnce(&Bytes<Memory>) -> Result<R, i64>) -> Result<R, i64> {
        const { super::maps::access::data::<V>() };
        show(
            // SAFETY: The slot is a place in a map with a V, and any bytes are
            // a V. The verifier refuses other memory.
            |to| unsafe {
                raw::dynptr_from_mem(self.as_ptr().cast(), size_of::<V>() as u64, 0, to)
            },
            body,
        )
    }
}

macro_rules! copies {
    ($pointer:ident, $value:ident, $text:ident) => {
        unsafe extern "C" {
            fn $value(to: *const c_void, offset: u64, size: u64, from: *const c_void) -> i32;
            fn $text(to: *const c_void, offset: u64, size: u64, from: *const c_void) -> i32;
        }

        impl $pointer<u8> {
            /// Copy as many bytes as the range has into a range of a view.
            /// Needs Linux 6.16.
            ///
            /// # Errors
            ///
            /// Returns a negative Linux error if the range is not completely
            /// inside of the view, and for memory that cannot be read now.
            /// Some of the bytes can have changed even so.
            #[inline(always)]
            pub fn read_into<S: Bounded>(
                self,
                to: &Bytes<S>,
                range: Range<u64>,
            ) -> Result<(), i64> {
                let (start, len) = split::<S>(&range);

                // SAFETY: The view is live. The kernel checks the range, and
                // accepts any address to read from.
                status(
                    unsafe { $value(to.as_ptr(), start, len, self.address() as *const _) }.into(),
                )
            }

            /// Copy text and the zero byte at its end into a range of a view,
            /// cutting off what does not fit. The result is the number of
            /// bytes, with the zero byte. The rest of the range keeps what it
            /// had. Needs Linux 6.16.
            ///
            /// # Errors
            ///
            /// As for [`Self::read_into`].
            #[inline(always)]
            pub fn read_text_into<S: Bounded>(
                self,
                to: &Bytes<S>,
                range: Range<u64>,
            ) -> Result<u64, i64> {
                let (start, len) = split::<S>(&range);

                // SAFETY: As above.
                count(unsafe { $text(to.as_ptr(), start, len, self.address() as *const _) })
            }
        }
    };
}

copies!(
    UserPtr,
    bpf_probe_read_user_dynptr,
    bpf_probe_read_user_str_dynptr
);
copies!(
    KernelPtr,
    bpf_probe_read_kernel_dynptr,
    bpf_probe_read_kernel_str_dynptr
);

/// A number of bytes, or a negative error.
#[inline(always)]
fn count(result: i32) -> Result<u64, i64> {
    u64::try_from(result).map_err(|_| result.into())
}

unsafe extern "C" {
    fn bpf_copy_from_user_dynptr(
        to: *const c_void,
        offset: u64,
        size: u64,
        from: *const c_void,
    ) -> i32;
    fn bpf_copy_from_user_str_dynptr(
        to: *const c_void,
        offset: u64,
        size: u64,
        from: *const c_void,
    ) -> i32;
    fn bpf_copy_from_user_task_dynptr(
        to: *const c_void,
        offset: u64,
        size: u64,
        from: *const c_void,
        task: *mut c_void,
    ) -> i32;
    fn bpf_copy_from_user_task_str_dynptr(
        to: *const c_void,
        offset: u64,
        size: u64,
        from: *const c_void,
        task: *mut c_void,
    ) -> i32;
}

/// These wait for memory that is not loaded, which only a `sleepable` program
/// can do. An event in a ring holds back all later ones meanwhile. They need
/// Linux 6.16.
impl UserPtr<u8> {
    /// As [`Self::read_into`], and wait.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if the range is not completely inside of
    /// the view, and for an invalid address.
    #[inline(always)]
    pub fn read_waiting_into<S: Bounded>(
        self,
        to: &Bytes<S>,
        range: Range<u64>,
    ) -> Result<(), i64> {
        let (start, len) = split::<S>(&range);
        let from = self.address() as *const _;

        // SAFETY: The view is live. The kernel checks the range and the
        // address.
        status(unsafe { bpf_copy_from_user_dynptr(to.as_ptr(), start, len, from) }.into())
    }

    /// As [`Self::read_text_into`], and wait.
    ///
    /// # Errors
    ///
    /// As for [`Self::read_waiting_into`].
    #[inline(always)]
    pub fn read_text_waiting_into<S: Bounded>(
        self,
        to: &Bytes<S>,
        range: Range<u64>,
    ) -> Result<u64, i64> {
        let (start, len) = split::<S>(&range);
        let from = self.address() as *const _;

        // SAFETY: As above.
        count(unsafe { bpf_copy_from_user_str_dynptr(to.as_ptr(), start, len, from) })
    }

    /// As [`Self::read_waiting_into`], for an address in the process of
    /// another task.
    ///
    /// # Errors
    ///
    /// As for [`Self::read_waiting_into`].
    #[inline(always)]
    pub fn read_task_into<T, S: Bounded>(
        self,
        task: KernelPtr<T>,
        to: &Bytes<S>,
        range: Range<u64>,
    ) -> Result<(), i64> {
        let (start, len) = split::<S>(&range);
        let from = self.address() as *const _;
        let task = task.address() as *mut _;

        // SAFETY: As above. The verifier refuses anything but a task that is
        // alive.
        status(
            unsafe { bpf_copy_from_user_task_dynptr(to.as_ptr(), start, len, from, task) }.into(),
        )
    }

    /// As [`Self::read_text_waiting_into`], for an address in the process of
    /// another task.
    ///
    /// # Errors
    ///
    /// As for [`Self::read_waiting_into`].
    #[inline(always)]
    pub fn read_task_text_into<T, S: Bounded>(
        self,
        task: KernelPtr<T>,
        to: &Bytes<S>,
        range: Range<u64>,
    ) -> Result<u64, i64> {
        let (start, len) = split::<S>(&range);
        let from = self.address() as *const _;
        let task = task.address() as *mut _;

        // SAFETY: As above.
        count(unsafe { bpf_copy_from_user_task_str_dynptr(to.as_ptr(), start, len, from, task) })
    }
}
