//! Facts about the types and functions of the kernel that a program runs in.
//! They differ between kernels, so a program asks for them by name and gets
//! the answers before Linux verifies it.

use core::marker::PhantomData;

use crate::Plain;

/// Layout of the questions, which an object asks in one read-only section.
#[doc(hidden)]
pub mod question {
    /// Section with nothing but questions, each aligned to eight bytes.
    pub const SECTION: &str = ".rodata.rsl.kernel";

    /// Byte offset of a member, whose size has to match.
    pub const OFFSET: u32 = 1;

    /// Size of a type or member in bytes.
    pub const SIZE: u32 = 2;

    /// Whether there is a type or member.
    pub const HAS_TYPE: u32 = 3;

    /// Whether there is a function.
    pub const HAS_FUNCTION: u32 = 4;

    /// Value in an enum.
    pub const CONSTANT: u32 = 5;

    /// Whether an enum has a value.
    pub const HAS_CONSTANT: u32 = 6;

    /// Whether there is a variable.
    pub const HAS_VARIABLE: u32 = 7;

    /// Number of a structure or union in the kernel's type information.
    pub const TYPE: u32 = 8;

    /// Byte offset of a member that is as wide as an address of the kernel.
    pub const ADDRESS: u32 = 9;

    /// Size of an address, for which the path is only an explanation.
    pub const LONG: u32 = 10;

    /// Answer for something that the kernel lacks, when the program checks
    /// for it. As an offset it makes every address unreadable.
    pub const ABSENT: u64 = 1 << 62;
}

/// One question, which the loader overwrites with its answer.
#[doc(hidden)]
#[repr(C, align(8))]
pub struct Question<const N: usize> {
    /// Zero until the object is bound to a kernel.
    answer: u64,

    /// What to find out.
    kind: u32,

    /// Size of the Rust type for a member.
    width: u32,

    /// Length of the path.
    len: u32,

    /// Names with dots between them.
    path: [u8; N],
}

impl<const N: usize> Question<N> {
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn new(kind: u32, width: usize, path: &str) -> Self {
        assert!(path.len() == N && N <= 512 && width <= 1 << 20);
        let mut bytes = [0; N];
        let mut i = 0;
        while i < N {
            bytes[i] = path.as_bytes()[i];
            i += 1;
        }
        Self {
            answer: 0,
            kind,
            width: width as u32,
            len: N as u32,
            path: bytes,
        }
    }

    #[must_use]
    #[inline]
    pub fn answer(&self) -> u64 {
        // SAFETY: The field is an initialized, aligned integer. The volatile
        // read keeps the compiler from using the zero that it knows.
        unsafe { (&raw const self.answer).read_volatile() }
    }
}

/// The answer about a type, whose number has 32 bits.
#[doc(hidden)]
#[must_use]
#[inline]
#[allow(clippy::cast_possible_truncation)]
pub fn type_id(answer: u64) -> u32 {
    answer as u32
}

/// Ask one question, for the macros below.
#[doc(hidden)]
#[macro_export]
macro_rules! ask_kernel {
    ($kind:ident, $width:expr, $path:expr) => {{
        #[cfg_attr(target_arch = "bpf", unsafe(link_section = ".rodata.rsl.kernel"))]
        static QUESTION: $crate::producer::kernel::Question<{ $path.len() }> =
            $crate::producer::kernel::Question::new(
                $crate::producer::kernel::question::$kind,
                $width,
                $path,
            );
        QUESTION.answer()
    }};
}

/// Whether the addresses of the running kernel have 32 bits.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
pub(super) fn has_narrow_addresses() -> bool {
    crate::ask_kernel!(LONG, 0, "the size of an address") == 4
}

/// Where a structure of the running kernel has a member of type `T`. Made by
/// [`field!`](crate::field).
pub struct Field<T> {
    /// Bytes from the start of the structure.
    offset: u64,

    /// Whether the kernel has 32 bits where the program has 64.
    #[cfg_attr(not(target_arch = "bpf"), allow(dead_code))]
    narrow: bool,

    /// Type of the member.
    member: PhantomData<fn() -> T>,
}

impl<T> Clone for Field<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Field<T> {}

impl<T> Field<T> {
    #[doc(hidden)]
    #[must_use]
    #[inline]
    pub fn at(offset: u64) -> Self {
        Self {
            offset,
            narrow: false,
            member: PhantomData,
        }
    }

    /// A member that is as wide as an address, with its size in the kernel.
    #[doc(hidden)]
    #[must_use]
    #[inline]
    pub fn address(offset: u64, size: u64) -> Self {
        Self {
            offset,
            narrow: size == 4,
            member: PhantomData,
        }
    }

    /// Whether the kernel has 32 bits where the program has 64.
    #[cfg(any(target_arch = "bpf", doc))]
    #[inline]
    pub(super) fn is_narrow(self) -> bool {
        self.narrow
    }

    /// Bytes from the start of the structure.
    #[must_use]
    #[inline]
    pub fn offset(self) -> u64 {
        self.offset
    }
}

/// An `unsigned long` of the kernel, or any other integer that is as wide as
/// its addresses, such as `size_t`. As a member in [`field!`](crate::field) it
/// has 32 bits on a 32-bit processor and 64 bits on others.
///
/// ```ignore
/// let start: u64 = area.load(field!(vm_area_struct.vm_start: Long)).get();
/// ```
///
/// Where a program keeps one itself, in a map for example, it has 64 bits. A
/// signed `long` of 32 bits arrives without its sign.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct Long(u64);

impl Long {
    /// The number.
    #[inline]
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for Long {
    #[inline]
    fn from(number: u64) -> Self {
        Self(number)
    }
}

impl From<Long> for u64 {
    #[inline]
    fn from(number: Long) -> Self {
        number.0
    }
}

// SAFETY: This is one integer.
unsafe impl Plain for Long {
    const ADDRESS: bool = true;
}

/// Find a member of a kernel structure in whatever kernel runs the program.
///
/// ```ignore
/// #[fentry(wake_up_new_task)]
/// fn started(ctx: Context<FEntry>, task: KernelPtr<u8>) {
///     let pid = task.load(field!(task_struct.pid: i32));
///     let name = task.get(field!(task_struct.comm: Text<16>));
///     let parent = task.load(field!(task_struct.real_parent: KernelPtr<u8>));
/// }
/// ```
///
/// The type has to be [`Plain`]. The path can go through nested structures and arrays, as in
/// `pid.numbers[0].nr: i32`, but not through pointers.
/// Follow a pointer with another `load` or `get`.
///
/// The members of a structure have the same sizes on every processor, apart
/// from pointers and `long`, which 32-bit processors have with half the size.
/// Give those the types `KernelPtr`, `UserPtr` and [`Long`], as in
/// `vm_area_struct.vm_start: Long`. The program then runs on both kinds.
///
/// Binding the object to a kernel fails if the member does not exist or has
/// another size than the given type. If some kernels lack it, check with
/// [`kernel_has!`](crate::kernel_has) first. A bit field has no address, so
/// there is no `Field` for one.
#[macro_export]
macro_rules! field {
    ($root:ident $(. $member:ident $([$index:literal])*)+ : $ty:ty) => {
        if const { <$ty as $crate::Plain>::ADDRESS } {
            $crate::producer::Field::<$ty>::address(
                $crate::field!(@ask ADDRESS, $ty, $root $(. $member $([$index])*)+),
                $crate::field!(@ask SIZE, $ty, $root $(. $member $([$index])*)+),
            )
        } else {
            $crate::producer::Field::<$ty>::at(
                $crate::field!(@ask OFFSET, $ty, $root $(. $member $([$index])*)+),
            )
        }
    };
    (@ask $kind:ident, $ty:ty, $root:ident $(. $member:ident $([$index:literal])*)+) => {
        $crate::ask_kernel!(
            $kind,
            ::core::mem::size_of::<$ty>(),
            concat!(
                stringify!($root)
                $(, ".", stringify!($member) $(, "[", stringify!($index), "]")*)+
            )
        )
    };
}

/// Whether the kernel that runs the program has a function, a variable, a
/// type, a member of one, or a value in an enum.
///
/// ```ignore
/// if kernel_has!(fn bpf_task_from_vpid) { /* … call it … */ }
/// if kernel_has!(static runqueues) { /* … use it with per_cpu! … */ }
/// if kernel_has!(task_struct.sched_ext) { /* … */ }
/// if kernel_has!(enum bpf_func_id::BPF_FUNC_loop) { /* … */ }
/// ```
///
/// The verifier knows the answer too, and skips what a program does not reach
/// on this kernel. The program can therefore use the thing behind the check.
#[macro_export]
macro_rules! kernel_has {
    (fn $name:ident) => {
        $crate::ask_kernel!(HAS_FUNCTION, 0, stringify!($name)) != 0
    };
    (static $name:ident) => {
        $crate::ask_kernel!(HAS_VARIABLE, 0, stringify!($name)) != 0
    };
    (enum $name:ident :: $value:ident) => {
        $crate::ask_kernel!(
            HAS_CONSTANT,
            0,
            concat!(stringify!($name), ".", stringify!($value))
        ) != 0
    };
    ($root:ident $(. $member:ident)*) => {
        $crate::ask_kernel!(
            HAS_TYPE,
            0,
            concat!(stringify!($root) $(, ".", stringify!($member))*)
        ) != 0
    };
}

/// Value of an enum of the running kernel, as an `i64`.
///
/// ```ignore
/// let running = kernel_enum!(pid_type::PIDTYPE_TGID);
/// ```
///
/// Binding the object fails if there is no such value, unless the program
/// checks for it with [`kernel_has!`](crate::kernel_has).
#[macro_export]
macro_rules! kernel_enum {
    ($name:ident :: $value:ident) => {
        i64::from_ne_bytes(
            $crate::ask_kernel!(
                CONSTANT,
                0,
                concat!(stringify!($name), ".", stringify!($value))
            )
            .to_ne_bytes(),
        )
    };
}

/// Size in bytes of a type of the running kernel, or of a member of one.
///
/// ```ignore
/// let size = kernel_size!(task_struct);
/// ```
#[macro_export]
macro_rules! kernel_size {
    ($root:ident $(. $member:ident)*) => {
        $crate::ask_kernel!(
            SIZE,
            0,
            concat!(stringify!($root) $(, ".", stringify!($member))*)
        )
    };
}

/// Number of a structure or union in the running kernel's type information,
/// as a `u32`. Some kernel functions take a type that way.
///
/// ```ignore
/// unsafe extern "C" {
///     fn bpf_rdonly_cast(object: *const c_void, ty: u32) -> *const c_void;
/// }
/// let task = unsafe { bpf_rdonly_cast(address, kernel_type!(task_struct)) };
/// ```
///
/// Binding the object fails if the kernel itself has no such type, unless the
/// program checks for it with [`kernel_has!`](crate::kernel_has). Types of a
/// module do not count, because their numbers mean nothing without it, and
/// neither does a `typedef`. `kernel_has!` finds both, so it does not help
/// with those.
#[macro_export]
macro_rules! kernel_type {
    ($name:ident) => {
        $crate::producer::kernel::type_id($crate::ask_kernel!(TYPE, 0, stringify!($name)))
    };
}

/// The copy that this CPU has of a per-CPU variable of the kernel, or the one
/// of the given CPU.
///
/// ```ignore
/// let queue = per_cpu!(runqueues);
/// let running = queue.load(field!(rq.nr_running: u32));
/// let first = per_cpu!(runqueues, 0);
/// ```
///
/// The first form is a [`KernelPtr<u8>`](crate::producer::KernelPtr). The
/// second is an `Option` of one, `None` for a CPU that does not exist.
#[macro_export]
macro_rules! per_cpu {
    ($name:ident) => {
        $crate::producer::this_cpu_copy({
            unsafe extern "C" {
                static $name: u8;
            }
            &raw const $name
        })
    };
    ($name:ident, $cpu:expr) => {
        $crate::producer::cpu_copy(
            {
                unsafe extern "C" {
                    static $name: u8;
                }
                &raw const $name
            },
            $cpu,
        )
    };
}
