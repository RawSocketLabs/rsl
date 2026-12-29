//! What goes to the host: events, stacks and performance counters.

use core::ffi::c_void;
use core::mem::forget;
use core::ops::{ControlFlow, Deref, DerefMut};
use core::ptr::{NonNull, null_mut};

use super::access::{input, map};
use super::{PerfCounters, PerfEvents, Ring, StackTrace, UserRing};
use crate::Plain;
use crate::producer::bytes::{Bytes, Memory, Record, lend};
use crate::producer::context::{Context, Reading, SkBuff, XdpFrame};
use crate::producer::helpers::fill;
use crate::producer::raw;
use crate::stack::{Id, Space};

/// Do not wake the host (`BPF_RB_NO_WAKEUP`).
const QUIET: u64 = 1;

/// Wake the host even if it has not read earlier events
/// (`BPF_RB_FORCE_WAKEUP`).
const WAKE: u64 = 2;

/// The entry of the CPU that runs the program (`BPF_F_CURRENT_CPU`).
const THIS_CPU: u64 = 0xffff_ffff;

impl<const DEPTH: usize> StackTrace<DEPTH> {
    /// Intern a stack and return its map-local key. Skip up to 255
    /// leaf frames. This never requests replacement or hash-only matches.
    ///
    /// # Safety
    ///
    /// Pass the unmodified live context for this invocation of a program
    /// type that permits `bpf_get_stackid`.
    ///
    /// # Errors
    ///
    /// Returns the signed helper error for a collision, full map,
    /// unavailable stack or other kernel failure. Zero is a valid ID.
    #[must_use = "account for failed stack captures"]
    #[inline(always)]
    pub unsafe fn capture(
        &'static self,
        context: *const u8,
        space: Space,
        skip: u8,
    ) -> Result<Id, i64> {
        // SAFETY: The helper receives the original invocation context, a
        // verifier-resolved stack map and defined flag bits.
        let result =
            unsafe { raw::get_stackid(context.cast_mut().cast(), map(self), space.flags(skip)) };
        Id::from_helper(result)
    }
}

impl<T: Plain> Ring<T> {
    /// Copy an event into the ring. Returns false when the event is lost,
    /// usually because the ring is full. Count losses in a separate map.
    ///
    /// This wakes a sleeping host if it had read everything before. While
    /// older events wait, Linux saves the call, because the first of them
    /// woke the host already.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send(&'static self, event: &T) -> bool {
        // SAFETY: The helper synchronously copies the event, whose bytes are
        // all initialized because T is Plain. It does not write to it. The
        // verifier validates the map and source memory.
        let status =
            unsafe { raw::ringbuf_output(map(self), input(event), size_of::<T>() as u64, 0) };
        status == 0
    }

    /// As [`Self::send`], without waking the host. This saves time when
    /// events come in large numbers.
    ///
    /// A host that sleeps now sees the event only after
    /// [`Self::send_and_wake`] or its own timeout. A later [`Self::send`] does
    /// not wake it, because an event is already waiting.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send_quietly(&'static self, event: &T) -> bool {
        // SAFETY: As for `send`.
        let status =
            unsafe { raw::ringbuf_output(map(self), input(event), size_of::<T>() as u64, QUIET) };
        status == 0
    }

    /// As [`Self::send`], and wake the host in any case. Use it after a
    /// number of events that were sent quietly.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send_and_wake(&'static self, event: &T) -> bool {
        // SAFETY: As for `send`.
        let status =
            unsafe { raw::ringbuf_output(map(self), input(event), size_of::<T>() as u64, WAKE) };
        status == 0
    }

    /// Take room for an event in the ring and fill it there. This is the way
    /// for events that do not fit on the program's stack of 512 bytes. `None`
    /// if there is no room. Then the event is lost.
    ///
    /// The place still has bytes of earlier events, so set every field.
    ///
    /// ```ignore
    /// let Some(mut event) = EVENTS.reserve() else {
    ///     return;
    /// };
    /// event.thread = pid_tgid();
    /// event.path = path.read_text().unwrap_or(Text::empty());
    /// event.submit();
    /// ```
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn reserve(&'static self) -> Option<Reserved<T>> {
        const {
            assert!(
                align_of::<T>() <= 8,
                "the ring aligns an event to eight bytes"
            )
        };

        // SAFETY: The helper returns room for the requested size or null.
        let room = unsafe { raw::ringbuf_reserve(map(self), size_of::<T>() as u64, 0) };
        NonNull::new(room.cast()).map(Reserved)
    }
}

impl Ring<[u8]> {
    /// Take room for an event of `len` bytes and let the closure fill it. The
    /// host gets the event if the closure returns `Ok`, and is woken as for
    /// [`Ring::send`]. Needs Linux 5.19.
    ///
    /// The room still has bytes of earlier events, so set all of them. Its
    /// size cannot change any more.
    ///
    /// ```ignore
    /// let sent = EVENTS.send_with(8 + len, |event| {
    ///     event.write(0, &len)?;
    ///     path.read_into(event, 8..8 + u64::from(len))
    /// });
    /// if sent.is_err() {
    ///     let _ = LOST.increment(0);
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if there is no room, and otherwise the
    /// error of the closure. The event is lost then.
    #[inline(always)]
    pub fn send_with(
        &'static self,
        len: u32,
        body: impl FnOnce(&Bytes<Record>) -> Result<(), i64>,
    ) -> Result<(), i64> {
        self.lend(len, 0, body)
    }

    /// As [`Self::send_with`], without waking the host, as
    /// [`Ring::send_quietly`] does.
    ///
    /// # Errors
    ///
    /// As for [`Self::send_with`].
    #[inline(always)]
    pub fn send_quietly_with(
        &'static self,
        len: u32,
        body: impl FnOnce(&Bytes<Record>) -> Result<(), i64>,
    ) -> Result<(), i64> {
        self.lend(len, QUIET, body)
    }

    /// As [`Self::send_with`], and wake the host in any case, as
    /// [`Ring::send_and_wake`] does.
    ///
    /// # Errors
    ///
    /// As for [`Self::send_with`].
    #[inline(always)]
    pub fn send_and_wake_with(
        &'static self,
        len: u32,
        body: impl FnOnce(&Bytes<Record>) -> Result<(), i64>,
    ) -> Result<(), i64> {
        self.lend(len, WAKE, body)
    }

    #[inline(always)]
    fn lend(
        &'static self,
        len: u32,
        flags: u64,
        body: impl FnOnce(&Bytes<Record>) -> Result<(), i64>,
    ) -> Result<(), i64> {
        lend(
            // SAFETY: The helper takes a ring and a free place for the view.
            |view| unsafe { raw::ringbuf_reserve_dynptr(map(self), len, 0, view) },
            body,
            // SAFETY: This gives the room up once, and no reference to the
            // view is left. An unused one stays in the ring until the host
            // passes it, so the host has to wake for it.
            |view, filled| unsafe {
                if filled {
                    raw::ringbuf_submit_dynptr(view, flags);
                } else {
                    raw::ringbuf_discard_dynptr(view, 0);
                }
            },
        )
    }
}

impl<T: ?Sized> Ring<T> {
    /// Bytes in the ring that the host has not read yet.
    #[inline(always)]
    #[must_use]
    pub fn unread(&'static self) -> u64 {
        // SAFETY: Zero asks for BPF_RB_AVAIL_DATA.
        unsafe { raw::ringbuf_query(map(self), 0) }
    }

    /// Bytes in the ring. This is more than what [`Self::new`] got if a page
    /// of the machine is larger.
    #[inline(always)]
    #[must_use]
    pub fn capacity(&'static self) -> u64 {
        // SAFETY: One asks for BPF_RB_RING_SIZE.
        unsafe { raw::ringbuf_query(map(self), 1) }
    }
}

/// Room for one event in a [`Ring`]. The host sees the event after
/// [`Self::submit`]. Without it the room is given back unused.
pub struct Reserved<T>(NonNull<T>);

impl<T: Plain> Deref for Reserved<T> {
    type Target = T;

    #[inline(always)]
    fn deref(&self) -> &T {
        // SAFETY: The room belongs to this value alone, is aligned to eight
        // bytes, and always holds some bytes, which are a T.
        unsafe { self.0.as_ref() }
    }
}

impl<T: Plain> DerefMut for Reserved<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: As above.
        unsafe { self.0.as_mut() }
    }
}

impl<T> Reserved<T> {
    /// Hand the event to the host, and wake it as [`Ring::send`] does.
    #[inline(always)]
    pub fn submit(self) {
        // SAFETY: This takes the room, which is given up exactly once.
        unsafe { raw::ringbuf_submit(self.0.as_ptr().cast(), 0) };
        forget(self);
    }

    /// Hand the event to the host without waking it, as
    /// [`Ring::send_quietly`] does.
    #[inline(always)]
    pub fn submit_quietly(self) {
        // SAFETY: This takes the room, which is given up exactly once.
        unsafe { raw::ringbuf_submit(self.0.as_ptr().cast(), QUIET) };
        forget(self);
    }

    /// Hand the event to the host and wake it in any case, as
    /// [`Ring::send_and_wake`] does.
    #[inline(always)]
    pub fn submit_and_wake(self) {
        // SAFETY: This takes the room, which is given up exactly once.
        unsafe { raw::ringbuf_submit(self.0.as_ptr().cast(), WAKE) };
        forget(self);
    }
}

impl<T> Drop for Reserved<T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The room was not submitted, and this gives it up once.
        // The place stays in the ring until the host passes it. The host must
        // wake for that, or a later event would find it behind and not wake it.
        unsafe { raw::ringbuf_discard(self.0.as_ptr().cast(), 0) }
    }
}

impl<T: Plain> UserRing<T> {
    /// Run a closure for each record that the host has sent, oldest first,
    /// until it breaks. This takes the records out of the ring, also the one
    /// at which it breaks. The result is their number.
    ///
    /// Linux does not wake a program for a record, so do this in one that runs
    /// often, or let the host run a `syscall` program after it sent something.
    ///
    /// ```ignore
    /// #[map]
    /// static TARGETS: UserRing<Target> = UserRing::new(4096);
    ///
    /// let count = TARGETS.receive(|target| {
    ///     let _ = WATCHED.update(&target.id, &target.limit, Update::Any);
    ///     ControlFlow::Continue(())
    /// })?;
    /// ```
    ///
    /// Linux does not check what the host sends. A record that is too short for
    /// a `T` is counted but not shown, and of a longer one this shows the start.
    /// Each record is copied to the program's stack of 512 bytes. Use a
    /// `UserRing<[u8]>` for larger ones.
    ///
    /// One call takes 131072 records at most, also counting those that the host
    /// discarded.
    ///
    /// # Errors
    ///
    /// Returns `-EBUSY` while another `receive` of this ring runs, on any CPU or
    /// around this one, and another negative Linux error if the host broke the
    /// ring.
    #[inline(always)]
    pub fn receive(&'static self, mut step: impl FnMut(T) -> ControlFlow<()>) -> Result<u32, i64> {
        drain(map(self), |record| match record.read(0) {
            Ok(value) => step(value),
            Err(_) => ControlFlow::Continue(()),
        })
    }
}

impl UserRing<[u8]> {
    /// Run a closure for each record that the host has sent, oldest first,
    /// until it breaks. This takes the records out of the ring, also the one
    /// at which it breaks. The result is their number.
    ///
    /// Everything that is said of a ring with one type of record holds here.
    ///
    /// # Errors
    ///
    /// Returns `-EBUSY` while another `receive` of this ring runs, on any CPU or
    /// around this one, and another negative Linux error if the host broke the
    /// ring.
    #[inline(always)]
    pub fn receive(
        &'static self,
        step: impl FnMut(&Bytes<Memory>) -> ControlFlow<()>,
    ) -> Result<u32, i64> {
        drain(map(self), step)
    }
}

/// Run a closure for each record of a user ring until it breaks.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[inline(always)]
fn drain<F>(ring: *mut c_void, mut step: F) -> Result<u32, i64>
where
    F: FnMut(&Bytes<Memory>) -> ControlFlow<()>,
{
    // As in `walk`: a closure without captures has no memory to point to.
    let state = if size_of::<F>() == 0 {
        null_mut()
    } else {
        (&raw mut step).cast()
    };

    // SAFETY: The callback has the signature that this helper calls, and gets
    // the state above, which outlives the synchronous call. The verifier
    // checks the map.
    let count = unsafe { raw::user_ringbuf_drain(ring, take::<F> as *mut _, state, 0) };
    if count < 0 {
        Err(count)
    } else {
        Ok(count as u32)
    }
}

/// Run a closure of [`drain`] once. Linux stops after the result one.
extern "C" fn take<F>(record: *const Bytes<Memory>, state: *mut F) -> u64
where
    F: FnMut(&Bytes<Memory>) -> ControlFlow<()>,
{
    let state = if size_of::<F>() == 0 {
        NonNull::dangling().as_ptr()
    } else {
        state
    };

    // SAFETY: Only `drain` passes this function on, with its own closure, and
    // nothing else uses the closure during the call. The helper passes a view
    // that lives as long as the call.
    let (step, record) = unsafe { (&mut *state, &*record) };
    u64::from(step(record).is_break())
}

impl<T: Plain> PerfEvents<T> {
    /// Copy an event into the buffer of this CPU. Returns false when the
    /// event is lost, because the buffer is full or the host has none.
    ///
    /// Programs with typed arguments (`tp_btf`, `fentry`, `lsm`), traces and
    /// packet programs can use this. The verifier refuses the others.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send<Kind>(&'static self, context: &Context<'_, Kind>, event: &T) -> bool {
        // SAFETY: The helper takes the live context and copies the event,
        // whose bytes are all initialized.
        let status = unsafe {
            raw::perf_event_output(
                context.handle(),
                map(self),
                THIS_CPU,
                input(event),
                size_of::<T>() as u64,
            )
        };
        status == 0
    }

    /// As [`Self::send`], with the first `len` bytes of the packet behind the
    /// event. The packet must have that many.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send_with_packet(&'static self, packet: &impl Packet, event: &T, len: u16) -> bool {
        // SAFETY: As for `send`. The helper checks the length.
        let status = unsafe {
            raw::perf_event_output(
                packet.handle(),
                map(self),
                THIS_CPU | u64::from(len) << 32,
                input(event),
                size_of::<T>() as u64,
            )
        };
        status == 0
    }
}

mod sealed {
    pub trait Sealed {
        /// The context for a helper.
        fn handle(&self) -> *mut core::ffi::c_void;
    }
}

/// A packet that [`PerfEvents::send_with_packet`] can copy.
pub trait Packet: sealed::Sealed {}

macro_rules! packets {
    ($($name:ident)*) => {$(
        impl sealed::Sealed for $name<'_> {
            #[inline(always)]
            fn handle(&self) -> *mut core::ffi::c_void {
                $name::handle(self)
            }
        }

        impl Packet for $name<'_> {}
    )*};
}

packets!(SkBuff XdpFrame);

impl<'ctx, Kind> sealed::Sealed for Context<'ctx, Kind>
where
    Self: Deref<Target: sealed::Sealed>,
{
    #[inline(always)]
    fn handle(&self) -> *mut core::ffi::c_void {
        sealed::Sealed::handle(&**self)
    }
}

impl<Kind> Packet for Context<'_, Kind> where Self: Deref<Target: Packet> {}

impl PerfCounters {
    /// Read the counter of this CPU.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example if the host
    /// opened no counter for this CPU.
    #[inline(always)]
    pub fn read(&'static self) -> Result<Reading, i64> {
        // SAFETY: The helper writes the three words of
        // struct bpf_perf_event_value.
        let [value, enabled, running] = unsafe {
            fill::<[u64; 3]>(|to, size| raw::perf_event_read_value(map(self), THIS_CPU, to, size))?
        };
        Ok(Reading {
            value,
            enabled,
            running,
        })
    }
}
